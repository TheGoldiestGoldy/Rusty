// SPDX-License-Identifier: GPL-3.0-or-later
// Pure editing helpers shared by the Arrangement, piano roll and track list.
// Keeping them free of egui state lets the regression tests pin the exact
// behaviour the owner reported (hidden MIDI past a trim, grid choices, track
// reordering, rubber-band selection and keyboard nudges).

use super::*;

/// The part of a MIDI note that is audible and visible inside a clip of
/// `clip_ticks` length, as `(start, end)` in clip-relative ticks. Notes that
/// begin before the clip start (hidden by a left trim) or at/after the clip
/// end, or are empty, return `None`: playback starts notes only inside the
/// clip, so what is drawn matches what is heard. Notes that cross the end are
/// cut at the clip boundary. Trims keep the hidden note data so that
/// extending the clip again reveals it, but nothing outside the clip may be
/// drawn, edited or played.
pub(super) fn visible_note_span(note: &MidiNote, clip_ticks: i64) -> Option<(i64, i64)> {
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
pub(super) fn clip_ticks_after_note_edit(clip_ticks: i64, edited: Option<&MidiNote>) -> i64 {
    edited.map_or(clip_ticks, |note| {
        clip_ticks.max(note.start.ticks().saturating_add(note.duration.ticks()))
    })
}

/// Track REC captures into: the armed Audio/MIDI track, otherwise the
/// selected Audio/MIDI track (which REC then arms), so the transport REC key
/// is never a dead end and no separate "record to" setting is needed.
pub(super) fn record_target_track(tracks: &[Track], selected: Option<u64>) -> Option<u64> {
    let recordable = |track: &&Track| matches!(track.kind, TrackKind::Audio | TrackKind::Midi);
    // With several armed tracks, the selected armed one takes the take.
    selected
        .filter(|id| {
            tracks
                .iter()
                .filter(recordable)
                .any(|track| track.id == *id && track.armed)
        })
        .or_else(|| {
            tracks
                .iter()
                .filter(recordable)
                .find(|track| track.armed)
                .map(|track| track.id)
        })
        .or_else(|| {
            selected.filter(|id| {
                tracks
                    .iter()
                    .filter(recordable)
                    .any(|track| track.id == *id)
            })
        })
}

/// Toggle one track's record arm. Audio tracks arm independently, so several
/// inputs can be monitored at once. A MIDI track's arm is exclusive among MIDI
/// tracks, since live MIDI plays (and records) into one instrument.
pub(super) fn toggle_track_arm(tracks: &mut [Track], id: u64) {
    let Some(kind) = tracks
        .iter()
        .find(|track| track.id == id)
        .map(|track| track.kind)
    else {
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
pub(super) enum ArrangeGrid {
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

pub(super) const ARRANGE_GRIDS: [ArrangeGrid; 11] = [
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
pub(super) enum EditDivision {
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
    pub(super) const ALL: [Self; 8] = [
        Self::Half,
        Self::Quarter,
        Self::Eighth,
        Self::Sixteenth,
        Self::ThirtySecond,
        Self::SixtyFourth,
        Self::OneTwentyEighth,
        Self::TwoFiftySixth,
    ];

    pub(super) const fn denominator(self) -> i64 {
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

    pub(super) const fn label(self) -> &'static str {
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

    pub(super) const fn ticks(self) -> i64 {
        4 * PPQ / self.denominator()
    }

    pub(super) fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|division| division.label() == text)
    }
}

impl ArrangeGrid {
    /// Grid step in ticks. Bar-based steps follow the time signature.
    pub(super) fn ticks(self, bar_ticks: i64) -> i64 {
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

    pub(super) fn from_division(division: EditDivision) -> Self {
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

    pub(super) fn label(self) -> &'static str {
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
    pub(super) fn lcd_label(self) -> &'static str {
        match self {
            Self::FourBars => "4BAR",
            Self::TwoBars => "2BAR",
            Self::Bar => "1BAR",
            other => other.label(),
        }
    }

    /// Word stored in the grid preference file.
    pub(super) fn key(self) -> &'static str {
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

    pub(super) fn parse(text: &str) -> Option<Self> {
        ARRANGE_GRIDS
            .into_iter()
            .find(|grid| grid.key() == text.trim())
    }

    /// The next finer (`finer`) or coarser spacing; stays put at either end.
    pub(super) fn step(self, finer: bool) -> Self {
        let index = ARRANGE_GRIDS
            .iter()
            .position(|grid| *grid == self)
            .unwrap_or(0);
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
pub(super) fn grid_paint_stride(quantum_ticks: i64, px_per_quarter: f32) -> i64 {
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
pub(super) fn grid_dot_ticks(
    bars: &[(u64, i64, TimeSignature)],
    grid: ArrangeGrid,
    px_per_quarter: f32,
    first: i64,
    last: i64,
) -> Vec<i64> {
    let mut dots = Vec::new();
    for &(_, start, signature) in bars {
        let length = daw_core::meter::bar_ticks(signature);
        if matches!(
            grid,
            ArrangeGrid::FourBars | ArrangeGrid::TwoBars | ArrangeGrid::Bar
        ) {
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
pub(super) enum EditorGridMode {
    #[default]
    Fixed,
    Adaptive,
}

impl EditorGridMode {
    pub(super) const FILE: &str = "arrange-grid-mode";

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Adaptive => "adaptive",
        }
    }

    /// Missing or invalid text means Fixed.
    pub(super) fn parse(text: &str) -> Self {
        match text.trim() {
            "adaptive" => Self::Adaptive,
            _ => Self::Fixed,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Adaptive => "adaptive",
        }
    }

    pub(super) fn toggled(self) -> Self {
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
pub(super) fn load_arrange_grid() -> ArrangeGrid {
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
pub(super) enum GridChoice {
    Spacing(ArrangeGrid),
    SnapOff,
}

/// "grid" submenu shared by every Arrangement right-click menu.
pub(super) fn grid_menu(
    ui: &mut egui::Ui,
    current: ArrangeGrid,
    snap: bool,
    choice: &mut Option<GridChoice>,
) {
    eg_menu_rule(ui);
    let now = if snap { current.label() } else { "off" };
    eg_submenu(ui, EgMenuItem::new("grid").value(now, snap), |ui| {
        grid_rows(ui, current, snap, choice);
    });
}

/// The grid sizes, and snap off.
pub(super) fn grid_rows(
    ui: &mut egui::Ui,
    current: ArrangeGrid,
    snap: bool,
    choice: &mut Option<GridChoice>,
) {
    for grid in ARRANGE_GRIDS {
        if ui
            .add(EgMenuItem::new(grid.label()).radio(snap && grid == current))
            .clicked()
        {
            *choice = Some(GridChoice::Spacing(grid));
            ui.close();
        }
    }
    eg_menu_rule(ui);
    if ui
        .add(EgMenuItem::new("snap off").keys("q").radio(!snap))
        .help("SNAP OFF", "turn snapping off. key q toggles it.")
        .clicked()
    {
        *choice = Some(GridChoice::SnapOff);
        ui.close();
    }
}

/// Round to a grid rooted at a nonnegative origin, breaking ties forward.
pub(super) fn nearest_edit_grid_tick(tick: i64, origin: i64, quantum: i64) -> i64 {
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
    assert_eq!(
        nearest_edit_grid_tick(i64::MAX, 0, 15),
        i64::MAX - i64::MAX % 15
    );
}

/// Snap an absolute tick to the nearest grid line (or leave it when off).
#[cfg(test)]
fn snap_to_grid(tick: i64, snap: bool, grid_ticks: i64) -> i64 {
    if !snap {
        return tick.max(0);
    }
    nearest_edit_grid_tick(tick.max(0), 0, grid_ticks.max(1))
}

pub(super) fn snap_timeline_tick(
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
    if tick - left < right - tick {
        left
    } else {
        right
    }
}

/// Grid lines bracketing the given tick: the line at or before it and the
/// next one. One lattice for constant and changing meters: note divisions
/// restart at every real bar start (the last cell of a bar may be shorter);
/// bar groups count zero-based global bar indices.
pub(super) fn arrangement_grid_bounds(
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
            return (
                start + left,
                start.saturating_add((left + quantum).min(length)),
            );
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
        (tick.saturating_add(q - 1) / q)
            .saturating_sub(1)
            .saturating_mul(q)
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
pub(super) fn track_insertion_index(rows: &[(u64, f32, f32)], pointer_y: f32) -> usize {
    rows.iter()
        .filter(|(_, top, bottom)| (top + bottom) * 0.5 < pointer_y)
        .count()
}

/// Move the `moving` tracks (keeping their relative order) so they sit before
/// the track that was at `insert_before` in the current order. Returns true
/// when the order changed.
fn reorder_tracks(tracks: &mut Vec<Track>, moving: &[u64], insert_before: usize) -> bool {
    let before = tracks.iter().map(|track| track.id).collect::<Vec<_>>();
    let insert_before = insert_before.min(tracks.len());
    // Count moving tracks above the slot: removing them shifts the slot up.
    let shift = tracks[..insert_before]
        .iter()
        .filter(|track| moving.contains(&track.id))
        .count();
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
pub(super) fn tracks_in_band(rows: &[(u64, f32, f32)], y0: f32, y1: f32) -> Vec<u64> {
    let (low, high) = (y0.min(y1), y0.max(y1));
    rows.iter()
        .filter(|(_, top, bottom)| *bottom > low && *top < high)
        .map(|(id, ..)| *id)
        .collect()
}

/// Rubber-band or track-header drag in progress on the Arrangement.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum ArrangeGesture {
    /// Selected tracks being dragged to a new position.
    MoveTracks(Vec<u64>),
    /// Selection box from this corner.
    Band(Pos2),
}

/// A finished Arrangement gesture, applied after the frame's layout.
pub(super) enum GestureDone {
    Move(Vec<u64>, usize),
    Band(Vec<u64>, Vec<(u64, u64)>),
}

impl Studio {
    /// Select tracks from a header click. Shift or Ctrl adds or removes one
    /// track; a plain click selects only that track.
    pub(super) fn click_track_header(&mut self, id: u64, add: bool) {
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

    /// A menu opened on this channel. It is now the channel the keys act on. A
    /// selection of several it belongs to stays whole.
    pub(super) fn focus_menu_channel(&mut self, id: u64) {
        let several = self.selected_channels();
        self.click_track_header(id, false);
        if several.len() > 1 && several.contains(&id) {
            self.selected_tracks = several;
        }
    }

    #[cfg(test)]
    fn track_is_selected(&self, id: u64) -> bool {
        self.selected_track == Some(id) || self.selected_tracks.contains(&id)
    }

    /// Finish a header drag: move the dragged tracks to `insert_before`.
    pub(super) fn finish_track_move(&mut self, moving: &[u64], insert_before: usize) {
        if self.audio_take_present() || self.midi_take_present() {
            self.status = "stop the current take before reordering tracks".into();
            return;
        }
        if reorder_tracks(&mut self.project.tracks, moving, insert_before) {
            self.dirty = true;
            self.status = if moving.len() == 1 {
                "moved track".into()
            } else {
                format!("moved {} tracks", moving.len())
            };
            self.restart_for_edit();
        }
    }

    /// Finish a rubber band: select the tracks it touched and the clips
    /// inside it.
    pub(super) fn finish_band_selection(
        &mut self,
        tracks: Vec<u64>,
        clips: Vec<(u64, u64)>,
        add: bool,
    ) {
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
            self.status = format!(
                "{} track{} selected",
                self.selected_tracks.len(),
                if self.selected_tracks.len() == 1 {
                    ""
                } else {
                    "s"
                }
            );
        }
    }

    /// Arrow-key clip move: one grid step (or one bar with Shift), landing on
    /// the grid when snapping is on. Returns false when nothing is selected.
    pub(super) fn nudge_selected_clips(&mut self, direction: i64, by_bar: bool) -> bool {
        if self.view != View::Arrangement || self.audio_take_present() || self.midi_take_present() {
            return false;
        }
        let Some(anchor) = self
            .selected_arrangement_clips()
            .map(|(_, clip)| clip.start.ticks())
            .min()
        else {
            return false;
        };
        let grid = if by_bar {
            ArrangeGrid::Bar
        } else {
            self.effective_arrange_grid()
        };
        let changes = &self.project.meter_changes;
        let initial = self.project.time_signature;
        let query = if direction < 0 {
            anchor.saturating_sub(1).max(0)
        } else {
            anchor
        };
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
    pub(super) fn move_selected_clips_vertically(&mut self, direction: i64) -> bool {
        if self.view != View::Arrangement || self.audio_take_present() || self.midi_take_present() {
            return false;
        }
        let ids: Vec<u64> = self
            .selected_arrangement_clips()
            .map(|(_, clip)| clip.id)
            .collect();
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
        let tracks = moves
            .iter()
            .flat_map(|&(_, from, to)| [self.project.tracks[from].id, self.project.tracks[to].id])
            .collect::<Vec<_>>();
        if !self.arrangement_tracks_unfrozen(tracks) {
            return true;
        }
        for (clip_id, from, to) in moves {
            let tracks = &mut self.project.tracks;
            if let Some(position) = tracks[from]
                .clips
                .iter()
                .position(|clip| clip.id == clip_id)
            {
                let clip = tracks[from].clips.remove(position);
                tracks[to].clips.push(clip);
                tracks[to].clips.sort_by_key(|clip| clip.start.ticks());
            }
        }
        if let Some(track) = self.project.tracks.iter().find(|track| {
            track
                .clips
                .iter()
                .any(|clip| Some(clip.id) == self.selected_clip)
        }) {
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
    pub(super) fn effective_arrange_grid(&self) -> ArrangeGrid {
        match self.arrange_grid_mode {
            EditorGridMode::Fixed => self.grid,
            EditorGridMode::Adaptive => adaptive_note_division(self.zoom, EditDivision::Half)
                .map_or(ArrangeGrid::Bar, ArrangeGrid::from_division),
        }
    }

    /// The Piano division in force, as above with Quarter as the fallback.
    pub(super) fn effective_piano_division(&self) -> EditDivision {
        match self.piano_grid_mode {
            EditorGridMode::Fixed => self.piano_edit_division,
            EditorGridMode::Adaptive => {
                adaptive_note_division(self.piano_zoom, EditDivision::Quarter)
                    .unwrap_or(EditDivision::Quarter)
            }
        }
    }

    /// The snap parameters a new Arrangement gesture freezes.
    pub(super) fn arrange_gesture_snap(
        &self,
        scroll_x: f32,
        time_origin_x: f32,
    ) -> EditGestureSnap<ArrangeGrid> {
        EditGestureSnap {
            grid: self.effective_arrange_grid(),
            enabled: self.snap,
            px_per_quarter: self.zoom,
            scroll_x,
            time_origin_x,
        }
    }

    /// The frozen parameters of the gesture in progress, else the live ones.
    pub(super) fn current_gesture_snap(&self) -> EditGestureSnap<ArrangeGrid> {
        self.arrange_drag
            .clip_snap()
            .unwrap_or_else(|| self.arrange_gesture_snap(0.0, 0.0))
    }

    pub(super) fn set_arrange_grid_mode(&mut self, mode: EditorGridMode) {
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
    pub(super) fn choose_piano_division(&mut self, division: EditDivision) {
        self.piano_edit_division = division;
        self.piano_grid_mode = EditorGridMode::Fixed;
        self.piano_snap = true;
        if let Some(legacy) = PianoGrid::from_division(division) {
            self.piano_grid = legacy;
        }
    }

    pub(super) fn apply_grid_choice(&mut self, choice: GridChoice) {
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
    pub(super) fn step_arrange_grid(&mut self, finer: bool) {
        let next = self.grid.step(finer);
        if next != self.grid {
            self.apply_grid_choice(GridChoice::Spacing(next));
        }
    }
}

/// Arrangement pixels per beat.
pub(super) const ARRANGE_ZOOM: (f32, f32) = (8.0, 512.0);
pub(super) const ARRANGE_ZOOM_DEFAULT: f32 = 56.0;
/// Piano roll pixels per beat.
pub(super) const PIANO_ZOOM: (f32, f32) = (20.0, 512.0);
pub(super) const PIANO_ZOOM_DEFAULT: f32 = 92.0;
/// Audio clip editor magnification; 1 fits the clip to the panel.
pub(super) const AUDIO_ZOOM: (f32, f32) = (1.0, 64.0);
/// One Ctrl+= / Ctrl+- step.
const ZOOM_STEP: f32 = 1.25;

/// Grid and view parameters captured when a timing gesture is accepted, so
/// zoom, scroll, mode or grid changes during the drag cannot change what the
/// preview and the commit snap to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EditGestureSnap<G> {
    pub(super) grid: G,
    pub(super) enabled: bool,
    pub(super) px_per_quarter: f32,
    pub(super) scroll_x: f32,
    pub(super) time_origin_x: f32,
}

/// A loop or punch bracket drag in progress: the frozen snap and the
/// brackets as they were, restored on Escape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RulerGesture {
    pub(super) snap: EditGestureSnap<ArrangeGrid>,
    pub(super) before: (Option<ArrangementLoop>, Option<ArrangementLoop>),
}

impl<G> EditGestureSnap<G> {
    /// Raw tick displacement for a pixel displacement at the frozen scale.
    pub(super) fn raw_ticks(&self, pixels: f32) -> i64 {
        (f64::from(pixels) / f64::from(self.px_per_quarter.max(f32::EPSILON)) * PPQ as f64).round()
            as i64
    }
}

/// Inclusive tick range of the visible timeline: `scroll_x` is the left edge
/// of the viewport in content coordinates, `time_origin_x` where tick 0 is
/// (after track headers or keys). Clamped to `0..=end_tick`. Computed in f64.
pub(super) fn viewport_tick_range(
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
    let last = to_tick(scroll_x + viewport_width.max(0.0))
        .ceil()
        .clamp(first as f64, end as f64) as i64;
    (first, last)
}

/// Screen x of `tick`, measured from a visible anchor (`visible_left_tick`
/// drawn at `visible_left_x`). The tick difference is taken in i128 so far
/// ticks keep full precision; only the viewport-relative offset becomes f32.
pub(super) fn tick_x(
    visible_left_x: f32,
    visible_left_tick: i64,
    tick: i64,
    px_per_quarter: f32,
) -> f32 {
    let delta = i128::from(tick) - i128::from(visible_left_tick);
    visible_left_x + (delta as f64 * f64::from(px_per_quarter) / PPQ as f64) as f32
}

/// The tick under screen `x`, rounded once and never negative.
pub(super) fn x_tick(
    visible_left_x: f32,
    visible_left_tick: i64,
    x: f32,
    px_per_quarter: f32,
) -> i64 {
    let delta = (f64::from(x) - f64::from(visible_left_x))
        / f64::from(px_per_quarter.max(f32::EPSILON))
        * PPQ as f64;
    (i128::from(visible_left_tick) + delta.round() as i128).clamp(0, i128::from(i64::MAX)) as i64
}

/// Grid dots for a note grid that has one origin (the Piano roll): every
/// `stride` cells of `quantum` inside `[first, last]`, starting at the first
/// multiple at or after `first`. Bounded by the range, not the song length.
pub(super) fn grid_ticks_in_range(first: i64, last: i64, quantum: i64, stride: i64) -> Vec<i64> {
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

pub(super) fn zoom_by(zoom: f32, factor: f32, (min, max): (f32, f32)) -> f32 {
    if !factor.is_finite() || factor <= 0.0 {
        return zoom.clamp(min, max);
    }
    (zoom * factor).clamp(min, max)
}

/// Horizontal scroll offset that keeps the content under `anchor_view_x`
/// (pointer position measured from the viewport's left edge) in place when
/// the scale changes from `old` to `new`. `origin` is the unscaled lead-in
/// (track headers, piano keys) before the scaled timeline starts.
pub(super) fn zoom_anchor_offset(
    old: f32,
    new: f32,
    origin: f32,
    scroll_x: f32,
    anchor_view_x: f32,
) -> f32 {
    let content_x = scroll_x + anchor_view_x;
    let units = ((content_x - origin) / old.max(f32::EPSILON)).max(0.0);
    (origin + units * new - anchor_view_x).max(0.0)
}

/// Which editor a zoom gesture applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ZoomTarget {
    /// The whole project timeline.
    Arrangement,
    /// The single-clip editor in the bottom panel (piano roll or audio).
    Detail,
}

/// A pending zoom: from Ctrl+= / Ctrl+-, or Ctrl+scroll (anchored at the
/// pointer). Applied by the editor that owns the target, which knows its
/// scroll geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ZoomRequest {
    pub(super) target: ZoomTarget,
    pub(super) factor: f32,
    /// Screen x to keep fixed; `None` keeps the left edge of the view.
    pub(super) anchor_x: Option<f32>,
}

impl Studio {
    /// Keyboard zoom goes to the editor under the pointer; the Arrangement
    /// is the default.
    pub(super) fn zoom_target_at(&self, pointer: Option<Pos2>) -> ZoomTarget {
        if self.detail == Detail::Clip && pointer.is_some_and(|pos| self.detail_rect.contains(pos))
        {
            ZoomTarget::Detail
        } else {
            ZoomTarget::Arrangement
        }
    }

    pub(super) fn request_keyboard_zoom(&mut self, pointer: Option<Pos2>, zoom_in: bool) {
        let target = self.zoom_target_at(pointer);
        self.zoom_request = Some(ZoomRequest {
            target,
            factor: if zoom_in { ZOOM_STEP } else { 1.0 / ZOOM_STEP },
            anchor_x: pointer.map(|pos| pos.x),
        });
    }

    pub(super) fn reset_zoom(&mut self, target: ZoomTarget) {
        match target {
            ZoomTarget::Arrangement => self.zoom = ARRANGE_ZOOM_DEFAULT,
            ZoomTarget::Detail => {
                self.piano_zoom = PIANO_ZOOM_DEFAULT;
                self.piano_view.reset_row_height();
                self.audio_editor.reset_zoom();
            }
        }
    }

    /// Take a pending keyboard zoom meant for `target`.
    pub(super) fn take_key_zoom(&mut self, target: ZoomTarget) -> Option<ZoomRequest> {
        let request = self.zoom_request.filter(|request| request.target == target);
        if request.is_some() {
            self.zoom_request = None;
        }
        request
    }
}

/// Ctrl+scroll (or a pinch) over `area`, anchored at the pointer.
pub(super) fn wheel_zoom_request(
    ui: &egui::Ui,
    target: ZoomTarget,
    area: Rect,
) -> Option<ZoomRequest> {
    let wheel = ui.input(|input| input.zoom_delta());
    ((wheel - 1.0).abs() > f32::EPSILON && ui.rect_contains_pointer(area)).then(|| ZoomRequest {
        target,
        factor: wheel,
        anchor_x: ui
            .input(|input| input.pointer.latest_pos())
            .map(|pos| pos.x),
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
    split_clip_in_project(project, track_id, clip_id, new_id, begin, end, plan).then_some(new_id)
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
    pub(super) fn enable_overlap_crossfades(&mut self, clip_ids: &[u64]) {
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
    pub(super) fn insert_time_selection(&mut self) -> bool {
        let Some((at, end)) = self.time_selection.filter(|(start, end)| end > start) else {
            self.error = Some("shift-drag a range on the ruler to insert silence".into());
            return false;
        };
        let length = end - at;
        if self.audio_take_present() || self.midi_take_present() {
            self.error = Some("finish recording before editing time".into());
            return false;
        }
        if at < 0 || length <= 0 {
            self.error = Some("the selected range is invalid".into());
            return false;
        }
        let frozen = self
            .project
            .tracks
            .iter()
            .find(|track| track.frozen.is_some());
        if let Some(track) = frozen {
            self.error = Some(format!("unfreeze '{}' before inserting time", track.name));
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
                    &mut self.project,
                    track_id,
                    clip_id,
                    at,
                    rate,
                    &mut self.next_id,
                ) && let Some(clip) = self.project.tracks[index]
                    .clips
                    .iter_mut()
                    .find(|clip| clip.id == right)
                {
                    clip.start = MusicalTime::from_ticks(at.saturating_add(length));
                }
            }
            for clip in &mut self.project.tracks[index].clips {
                if shift_ids.contains(&clip.id) {
                    clip.start = MusicalTime::from_ticks(clip.start.ticks().saturating_add(length));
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
    pub(super) fn delete_time_selection(&mut self) -> bool {
        let Some((start, end)) = self.time_selection.filter(|(start, end)| end > start) else {
            self.error = Some("shift-drag a range on the ruler to delete time".into());
            return false;
        };
        if self.audio_take_present() || self.midi_take_present() {
            self.error = Some("finish recording before editing time".into());
            return false;
        }
        if start < 0 || end <= start {
            self.error = Some("the selected range is invalid".into());
            return false;
        }
        let frozen = self
            .project
            .tracks
            .iter()
            .find(|track| track.frozen.is_some());
        if let Some(track) = frozen {
            self.error = Some(format!("unfreeze '{}' before deleting time", track.name));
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
                        &mut self.project,
                        track_id,
                        clip_id,
                        end,
                        rate,
                        &mut self.next_id,
                    ) {
                        self.project.tracks[index]
                            .clips
                            .retain(|clip| clip.id != clip_id);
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
                        &mut self.project,
                        track_id,
                        clip_id,
                        start,
                        rate,
                        &mut self.next_id,
                    ) {
                        let tail = split_clip_at(
                            &mut self.project,
                            track_id,
                            middle,
                            end,
                            rate,
                            &mut self.next_id,
                        );
                        if let Some(tail) = tail {
                            self.project.tracks[index]
                                .clips
                                .retain(|clip| clip.id != middle);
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
                    self.project.tracks[index]
                        .clips
                        .retain(|clip| clip.id != clip_id);
                }
            }
            for clip in &mut self.project.tracks[index].clips {
                if shift_ids.contains(&clip.id) {
                    clip.start = MusicalTime::from_ticks(clip.start.ticks().saturating_sub(length));
                }
            }
        }
        let exists = |id: u64| {
            self.project
                .tracks
                .iter()
                .any(|track| track.all_clips().any(|clip| clip.id == id))
        };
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
#[path = "studio_editing_tests.rs"]
mod editing_tests;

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
        assert!(
            tracks[0].armed && tracks[1].armed,
            "two inputs armed at once"
        );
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
        studio
            .project
            .tempo_map
            .insert(
                MusicalTime::from_ticks(3 * PPQ),
                Tempo::from_bpm(90.0).unwrap(),
            )
            .unwrap();
        studio.project.tracks[0]
            .automation
            .push(daw_core::AutomationLane::new(
                daw_core::AutomationTarget::Volume,
            ));
        studio.project.tracks[0].automation[0].set_point(MusicalTime::from_ticks(5 * PPQ), 0.5);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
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
        assert!(
            studio
                .project
                .tempo_map
                .changes()
                .any(|(at, _)| at.ticks() == 5 * PPQ)
        );
        assert_eq!(
            studio.project.tracks[0].automation[0].points[0]
                .time
                .ticks(),
            7 * PPQ
        );
        // Every track with arrangement clips split at the same transaction.
        for track in studio
            .project
            .tracks
            .iter()
            .filter(|track| !track.clips.is_empty())
        {
            assert_eq!(track.clips.len(), 2, "{} also split", track.name);
            assert!(
                track
                    .clips
                    .iter()
                    .all(|clip| clip.start.ticks() == 0 || clip.start.ticks() == 4 * PPQ)
            );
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
        studio
            .history
            .observe(&mut studio.project, selection, false);
        let before = studio.project.clone();
        studio.time_selection = Some((2 * PPQ, 4 * PPQ));
        assert!(studio.delete_time_selection());
        let clips = &studio.project.tracks[0].clips;
        assert_eq!(
            clips.len(),
            2,
            "cut through one clip leaves two parts: {clips:?}"
        );
        let left = clips.iter().find(|clip| clip.id == 2).unwrap();
        assert_eq!((left.start.ticks(), left.duration.ticks()), (0, 2 * PPQ));
        let tail = clips.iter().find(|clip| clip.id != 2).unwrap();
        assert_eq!(
            (tail.start.ticks(), tail.duration.ticks()),
            (2 * PPQ, 4 * PPQ)
        );
        let ClipKind::Midi(midi) = &tail.kind else {
            panic!("demo is MIDI")
        };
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
