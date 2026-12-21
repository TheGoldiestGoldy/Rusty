// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic note editing on the control thread.
//!
//! The UI owns selection and undo state; this module owns the musical math so
//! every piano-roll tool can be tested without constructing an egui context.

use std::collections::BTreeSet;

use crate::model::{NoteExpression, NoteExpressionPoint, push_note_expression_point};
use crate::{MidiNote, MusicalTime, PPQ, ScaleDefinition};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum QuantizePart {
    #[default]
    Starts,
    Ends,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuantizeSettings {
    pub grid_ticks: i64,
    pub strength_percent: u8,
    pub swing_percent: u8,
    pub part: QuantizePart,
    pub humanize_after_ms: f32,
    pub tempo_bpm: f64,
    pub seed: u64,
}

impl Default for QuantizeSettings {
    fn default() -> Self {
        Self {
            grid_ticks: PPQ / 4,
            strength_percent: 100,
            swing_percent: 50,
            part: QuantizePart::Starts,
            humanize_after_ms: 0.0,
            tempo_bpm: 120.0,
            seed: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrumDirection {
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlamDirection {
    Before,
    After,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArpeggioPattern {
    Up,
    Down,
    UpDown,
    Random,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordKind {
    Major,
    Minor,
    Diminished,
    Augmented,
    Sus2,
    Sus4,
    Major7,
    Minor7,
    Dominant7,
}

impl ChordKind {
    pub const ALL: [Self; 9] = [
        Self::Major,
        Self::Minor,
        Self::Diminished,
        Self::Augmented,
        Self::Sus2,
        Self::Sus4,
        Self::Major7,
        Self::Minor7,
        Self::Dominant7,
    ];

    pub const fn intervals(self) -> &'static [u8] {
        match self {
            Self::Major => &[0, 4, 7],
            Self::Minor => &[0, 3, 7],
            Self::Diminished => &[0, 3, 6],
            Self::Augmented => &[0, 4, 8],
            Self::Sus2 => &[0, 2, 7],
            Self::Sus4 => &[0, 5, 7],
            Self::Major7 => &[0, 4, 7, 11],
            Self::Minor7 => &[0, 3, 7, 10],
            Self::Dominant7 => &[0, 4, 7, 10],
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Major => "major",
            Self::Minor => "minor",
            Self::Diminished => "diminished",
            Self::Augmented => "augmented",
            Self::Sus2 => "sus2",
            Self::Sus4 => "sus4",
            Self::Major7 => "major 7",
            Self::Minor7 => "minor 7",
            Self::Dominant7 => "dominant 7",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RandomizeOptions {
    pub pitch_range: Option<(u8, u8)>,
    pub velocity_amount: u8,
    pub timing_ticks: i64,
    pub scale: Option<ScaleDefinition>,
    pub seed: u64,
}

fn is_selected(selection: Option<&BTreeSet<usize>>, index: usize) -> bool {
    selection.is_none_or(|indices| indices.contains(&index))
}

fn selected_indices(notes: &[MidiNote], selection: Option<&BTreeSet<usize>>) -> Vec<usize> {
    (0..notes.len())
        .filter(|&index| is_selected(selection, index))
        .collect()
}

fn quantize_target(tick: i64, grid: i64, swing_percent: u8, earliest: i64) -> i64 {
    let grid = grid.max(1);
    let tick = tick.max(0);
    let cell = tick / grid;
    let swing = f64::from(i16::from(swing_percent.min(75)) - 50) / 100.0;
    let offset = (grid as f64 * swing).round() as i64;
    let target_at = |index: i64| {
        let shift = if index % 2 == 1 { offset } else { 0 };
        index.saturating_mul(grid).saturating_add(shift).max(0)
    };
    [
        cell.saturating_sub(1).max(0),
        cell,
        cell.saturating_add(1),
        cell.saturating_add(2),
    ]
    .map(target_at)
    .into_iter()
    .filter(|&target| target >= earliest)
    .min_by_key(|target| tick.abs_diff(*target))
    .unwrap_or(tick)
}

pub fn ticks_for_ms(ms: f32, bpm: f64) -> i64 {
    (f64::from(ms.max(0.0)) * bpm.max(0.0) * PPQ as f64 / 60_000.0).round() as i64
}

pub fn note_end(note: &MidiNote) -> i64 {
    note.start.ticks().saturating_add(note.duration.ticks())
}

pub fn shift_note(note: &mut MidiNote, ticks: i64, pitch: i16) {
    note.start = MusicalTime::from_ticks(
        note.start
            .ticks()
            .saturating_add(ticks)
            .clamp(0, i64::MAX - 1),
    );
    note.pitch = pitch.clamp(0, 127) as u8;
}

pub fn duplicate_offset<'a>(notes: impl Iterator<Item = &'a MidiNote>) -> i64 {
    let (start, end) = notes.fold((i64::MAX, 0), |(start, end), note| {
        (start.min(note.start.ticks()), end.max(note_end(note)))
    });
    end.saturating_sub(start).max(0)
}

pub fn velocity_percent(percent: u8) -> u8 {
    clamp_velocity(f32::from(percent.min(100)) * 127.0 / 100.0)
}

pub fn clamp_velocity(value: f32) -> u8 {
    if value.is_finite() {
        value.round().clamp(1.0, 127.0) as u8
    } else {
        100
    }
}

/// Move every velocity by the same amount, each clamped on its own.
pub fn velocities_offset<Id: Copy>(base: &[(Id, u8)], delta: f32) -> Vec<(Id, u8)> {
    base.iter()
        .map(|&(id, velocity)| (id, clamp_velocity(f32::from(velocity) + delta)))
        .collect()
}

pub fn velocities_scaled<Id: Copy>(base: &[(Id, u8)], factor: f32) -> Vec<(Id, u8)> {
    base.iter()
        .map(|&(id, velocity)| (id, clamp_velocity(f32::from(velocity) * factor.max(0.0))))
        .collect()
}

/// Straight line in time from `from` (earliest note) to `to` (latest).
pub fn velocities_ramp<Id: Copy>(notes: &[(Id, i64)], from: u8, to: u8) -> Vec<(Id, u8)> {
    let first = notes.iter().map(|note| note.1).min().unwrap_or(0);
    let last = notes.iter().map(|note| note.1).max().unwrap_or(0);
    let span = last.saturating_sub(first).max(1) as f32;
    notes
        .iter()
        .map(|&(id, tick)| {
            let fraction = tick.saturating_sub(first) as f32 / span;
            (
                id,
                clamp_velocity(f32::from(from) + (f32::from(to) - f32::from(from)) * fraction),
            )
        })
        .collect()
}

pub fn velocities_random<Id: Copy>(ids: &[Id], lo: u8, hi: u8, seed: u64) -> Vec<(Id, u8)> {
    let (lo, hi) = (lo.min(hi).clamp(1, 127), lo.max(hi).clamp(1, 127));
    let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
    let span = u64::from(hi - lo) + 1;
    ids.iter()
        .map(|&id| {
            // xorshift64*; the same seed gives the same values.
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            let random = state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33;
            (id, lo + (random % span) as u8)
        })
        .collect()
}

/// Compress (`factor < 1`) or expand (`factor > 1`) around the average.
pub fn velocities_contrast<Id: Copy>(base: &[(Id, u8)], factor: f32) -> Vec<(Id, u8)> {
    if base.is_empty() {
        return Vec::new();
    }
    let average = base.iter().map(|pair| f32::from(pair.1)).sum::<f32>() / base.len() as f32;
    base.iter()
        .map(|&(id, velocity)| {
            (
                id,
                clamp_velocity(average + (f32::from(velocity) - average) * factor),
            )
        })
        .collect()
}

fn deterministic_offset(rng: &mut u64, amount: i64) -> i64 {
    if amount <= 0 {
        return 0;
    }
    let span = (amount as u64) * 2 + 1;
    (i128::from(next_random(rng) % span) - i128::from(amount)) as i64
}

fn next_random(state: &mut u64) -> u64 {
    // SplitMix64, including a well-defined stream for seed zero.
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut bits = *state;
    bits = (bits ^ (bits >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    bits = (bits ^ (bits >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    bits ^ (bits >> 31)
}

/// Quantize selected note starts, ends, or both. The humanize value is in
/// milliseconds and is converted using the supplied BPM before being applied.
pub fn quantize(
    notes: &mut [MidiNote],
    selection: Option<&BTreeSet<usize>>,
    settings: QuantizeSettings,
) {
    quantize_at_tempo(notes, selection, settings, |_| settings.tempo_bpm);
}

/// Like [`quantize`], with the local tempo looked up at each note endpoint.
pub fn quantize_at_tempo(
    notes: &mut [MidiNote],
    selection: Option<&BTreeSet<usize>>,
    settings: QuantizeSettings,
    tempo_at: impl Fn(i64) -> f64,
) {
    quantize_on_grid(notes, selection, settings, 0, tempo_at);
}

/// Quantize clip-local notes against a shared grid. `clip_offset` is the
/// clip's start on that grid, and the tempo lookup takes a clip-local tick.
pub fn quantize_on_grid(
    notes: &mut [MidiNote],
    selection: Option<&BTreeSet<usize>>,
    settings: QuantizeSettings,
    clip_offset: i64,
    tempo_at: impl Fn(i64) -> f64,
) {
    let clip_offset = clip_offset.max(0);
    let strength = f64::from(settings.strength_percent.min(100)) / 100.0;
    let mut rng = settings.seed;
    let mut quantized = |tick: i64| {
        let target = quantize_target(
            tick.saturating_add(clip_offset),
            settings.grid_ticks,
            settings.swing_percent,
            clip_offset,
        )
        .saturating_sub(clip_offset);
        let displacement = (target.saturating_sub(tick) as f64 * strength).round() as i64;
        let approached = tick.saturating_add(displacement);
        let humanize = ticks_for_ms(settings.humanize_after_ms.abs(), tempo_at(approached));
        approached.saturating_add(deterministic_offset(&mut rng, humanize))
    };
    for (index, note) in notes.iter_mut().enumerate() {
        if !is_selected(selection, index) {
            continue;
        }
        let start = note.start.ticks();
        let new_start = match settings.part {
            QuantizePart::Ends => start,
            _ => quantized(start).clamp(0, i64::MAX - 1),
        };
        let length = match settings.part {
            QuantizePart::Starts => note.duration.ticks(),
            _ => quantized(note_end(note)).saturating_sub(new_start).max(1),
        };
        note.start = MusicalTime::from_ticks(new_start);
        note.duration = MusicalTime::from_ticks(length);
        if let Some(expression) = &note.expression {
            note.expression = Some(expression.cropped(0, length));
        }
    }
}

/// Make each selected note end at the next distinct selected onset.
pub fn legato(notes: &mut [MidiNote], selection: Option<&BTreeSet<usize>>) {
    let mut indices = selected_indices(notes, selection);
    indices.sort_by_key(|&index| notes[index].start);
    let mut next = None;
    let mut onset = None;
    for index in indices.into_iter().rev() {
        let start = notes[index].start.ticks();
        if onset != Some(start) {
            next = onset;
            onset = Some(start);
        }
        if let Some(end) = next {
            let length = end.saturating_sub(start).max(1);
            notes[index].duration = MusicalTime::from_ticks(length);
            if let Some(expression) = &notes[index].expression {
                notes[index].expression = Some(expression.cropped(0, length));
            }
        }
    }
}

pub fn set_length(notes: &mut [MidiNote], selection: Option<&BTreeSet<usize>>, ticks: i64) {
    let length = ticks.max(1);
    for (index, note) in notes.iter_mut().enumerate() {
        if is_selected(selection, index) {
            note.duration = MusicalTime::from_ticks(length);
            if let Some(expression) = &note.expression {
                note.expression = Some(expression.cropped(0, length));
            }
        }
    }
}

pub fn scale_length(
    notes: &mut [MidiNote],
    selection: Option<&BTreeSet<usize>>,
    numerator: i64,
    denominator: i64,
) {
    if denominator == 0 {
        return;
    }
    for (index, note) in notes.iter_mut().enumerate() {
        if is_selected(selection, index) {
            let old = note.duration.ticks().max(1);
            let ticks = old
                .saturating_mul(numerator)
                .checked_div(denominator)
                .unwrap_or(1)
                .max(1);
            note.duration = MusicalTime::from_ticks(ticks);
            if let Some(expression) = &note.expression {
                note.expression = Some(expression.scaled_to(old, ticks));
            }
        }
    }
}

/// Offset each selected chord in pitch order. `curve` is an exponent where 1.0 is
/// linear, values above 1 bunch the early notes, and values below 1 bunch the
/// late notes.
pub fn strum(
    notes: &mut [MidiNote],
    selection: Option<&BTreeSet<usize>>,
    delay_ticks: i64,
    direction: StrumDirection,
    curve: f32,
) {
    let mut indices = selected_indices(notes, selection);
    indices.sort_by_key(|&index| (notes[index].start, notes[index].pitch));
    let mut groups = Vec::new();
    for (position, &index) in indices.iter().enumerate() {
        if position == 0 || notes[index].start != notes[indices[position - 1]].start {
            groups.push(position);
        }
    }
    groups.push(indices.len());
    let exponent = f64::from(curve.clamp(0.1, 10.0));
    for range in groups.windows(2) {
        let chord = &indices[range[0]..range[1]];
        let last = chord.len() - 1;
        if last == 0 {
            continue;
        }
        for (position, &index) in chord.iter().enumerate() {
            let step = match direction {
                StrumDirection::Up => position,
                StrumDirection::Down => last - position,
            };
            let fraction = (step as f64 / last as f64).powf(exponent);
            let offset = (delay_ticks.max(0) as f64 * fraction).round() as i64;
            let pitch = i16::from(notes[index].pitch);
            shift_note(&mut notes[index], offset, pitch);
        }
    }
}

/// Add grace notes around each selected note. The original note remains in
/// place. Grace notes end by the next strike and those before tick zero are
/// omitted.
pub fn flam(
    notes: &mut Vec<MidiNote>,
    selection: Option<&BTreeSet<usize>>,
    count: usize,
    spacing_ticks: i64,
    velocity_decay_percent: u8,
    direction: FlamDirection,
) {
    if count == 0 || spacing_ticks <= 0 {
        return;
    }
    let mut additions = Vec::new();
    for (index, note) in notes.iter().enumerate() {
        if !is_selected(selection, index) {
            continue;
        }
        for step in 1..=count {
            let distance = spacing_ticks.saturating_mul(step as i64);
            let start = match direction {
                FlamDirection::Before => note.start.ticks().saturating_sub(distance),
                FlamDirection::After => note.start.ticks().saturating_add(distance),
            };
            if !(0..i64::MAX).contains(&start) {
                break;
            }
            let velocity = (f32::from(note.velocity)
                * (1.0 - f32::from(velocity_decay_percent.clamp(0, 100)) / 100.0).powi(step as i32))
            .round()
            .clamp(1.0, 127.0) as u8;
            let duration = note.duration.ticks().min(spacing_ticks).max(1);
            let expression = note
                .expression
                .as_ref()
                .map(|expression| expression.cropped(0, duration));
            additions.push(MidiNote {
                start: MusicalTime::from_ticks(start),
                duration: MusicalTime::from_ticks(duration),
                velocity,
                expression,
                ..note.clone()
            });
        }
    }
    notes.extend(additions);
}

/// Write a repeating arpeggio over the input phrase's time span. The caller
/// supplies just the notes to replace. Extremely long results are rejected so
/// editing malformed or very long clips cannot allocate unbounded note data.
pub fn arpeggiate(
    notes: &[MidiNote],
    rate_ticks: i64,
    gate_percent: u8,
    pattern: ArpeggioPattern,
    seed: u64,
) -> Option<Vec<MidiNote>> {
    const MAX_STEPS: i64 = 65_536;
    let Some(first_start) = notes.iter().map(|note| note.start.ticks()).min() else {
        return Some(Vec::new());
    };
    let end = notes.iter().map(note_end).max().unwrap_or(first_start);
    let rate = rate_ticks.max(1);
    let span = end.saturating_sub(first_start).max(1);
    let steps = 1 + (span - 1) / rate;
    if steps > MAX_STEPS {
        return None;
    }
    let mut pitches = notes.to_vec();
    pitches.sort_by_key(|note| (note.pitch, note.start));
    pitches.dedup_by_key(|note| note.pitch);
    let gate = ((i128::from(rate) * i128::from(gate_percent.clamp(1, 100))) / 100).max(1) as i64;
    let mut rng = seed;
    let mut result = Vec::with_capacity(steps as usize);
    for position in 0..steps as usize {
        let pitch_index = match pattern {
            ArpeggioPattern::Up => position % pitches.len(),
            ArpeggioPattern::Down => pitches.len() - 1 - position % pitches.len(),
            ArpeggioPattern::UpDown => {
                let period = pitches.len().saturating_mul(2).saturating_sub(2).max(1);
                let step = position % period;
                if step < pitches.len() {
                    step
                } else {
                    period - step
                }
            }
            ArpeggioPattern::Random => (next_random(&mut rng) % pitches.len() as u64) as usize,
        };
        let start = first_start.saturating_add(rate * position as i64);
        let duration = gate.min(end.saturating_sub(start).max(1));
        let expression = pitches[pitch_index]
            .expression
            .as_ref()
            .map(|expression| expression.cropped(0, duration));
        result.push(MidiNote {
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(duration),
            expression,
            ..pitches[pitch_index].clone()
        });
    }
    Some(result)
}

pub fn chop(notes: &mut Vec<MidiNote>, selection: Option<&BTreeSet<usize>>, pieces: usize) {
    if pieces < 2 {
        return;
    }
    for (index, note) in std::mem::take(notes).into_iter().enumerate() {
        if !is_selected(selection, index) {
            notes.push(note);
            continue;
        }
        let duration = note.duration.ticks().max(1);
        let pieces = duration.min(i64::try_from(pieces).unwrap_or(i64::MAX));
        let base = duration / pieces;
        let extra = duration % pieces;
        let mut start = note.start.ticks();
        for piece in 0..pieces {
            let length = base + i64::from(piece < extra);
            let offset = start.saturating_sub(note.start.ticks());
            let expression = note
                .expression
                .as_ref()
                .map(|expression| expression.cropped(offset, offset.saturating_add(length)));
            notes.push(MidiNote {
                start: MusicalTime::from_ticks(start),
                duration: MusicalTime::from_ticks(length),
                expression,
                ..note.clone()
            });
            start = start.saturating_add(length);
        }
    }
}

pub fn reverse(notes: &mut [MidiNote], selection: Option<&BTreeSet<usize>>) {
    let indices = selected_indices(notes, selection);
    let Some(&first) = indices.iter().min_by_key(|&&index| notes[index].start) else {
        return;
    };
    let min_start = notes[first].start.ticks();
    let max_end = indices
        .iter()
        .map(|&index| note_end(&notes[index]))
        .max()
        .unwrap_or(min_start);
    for index in indices {
        let relative_end = note_end(&notes[index]).saturating_sub(min_start);
        notes[index].start = MusicalTime::from_ticks(max_end.saturating_sub(relative_end));
    }
}

pub fn invert(notes: &mut [MidiNote], selection: Option<&BTreeSet<usize>>, centre: u8) {
    for (index, note) in notes.iter_mut().enumerate() {
        if is_selected(selection, index) {
            note.pitch = (i16::from(centre) * 2 - i16::from(note.pitch)).clamp(0, 127) as u8;
        }
    }
}

pub fn nearest_in_scale(pitch: u8, scale: ScaleDefinition) -> u8 {
    (0..=127)
        .filter(|candidate| scale.contains_midi_note(*candidate))
        .min_by_key(|candidate| (i16::from(*candidate).abs_diff(i16::from(pitch)), *candidate))
        .unwrap_or(pitch)
}

pub fn transpose_in_scale(
    notes: &mut [MidiNote],
    selection: Option<&BTreeSet<usize>>,
    degrees: i32,
    scale: ScaleDefinition,
) {
    for (index, note) in notes.iter_mut().enumerate() {
        if !is_selected(selection, index) {
            continue;
        }
        let pitch = nearest_in_scale(note.pitch, scale);
        let folded = scale.folded_index(pitch).unwrap_or(0) as i32;
        let max = scale.visible_note_count().saturating_sub(1) as i32;
        let target = folded.saturating_add(degrees).clamp(0, max) as usize;
        note.pitch = scale.midi_note_at_folded_index(target).unwrap_or(pitch);
    }
}

pub fn randomize(
    notes: &mut [MidiNote],
    selection: Option<&BTreeSet<usize>>,
    options: RandomizeOptions,
) {
    let pitches = options.pitch_range.map(|(low, high)| {
        (low.min(high).min(127)..=low.max(high).min(127))
            .filter(|&pitch| {
                options
                    .scale
                    .is_none_or(|scale| scale.contains_midi_note(pitch))
            })
            .collect::<Vec<_>>()
    });
    let mut rng = options.seed;
    for (index, note) in notes.iter_mut().enumerate() {
        if !is_selected(selection, index) {
            continue;
        }
        if let Some(pitches) = pitches.as_ref().filter(|pitches| !pitches.is_empty()) {
            note.pitch = pitches[(next_random(&mut rng) % pitches.len() as u64) as usize];
        }
        if options.velocity_amount > 0 {
            let amount = i64::from(options.velocity_amount);
            let delta = deterministic_offset(&mut rng, amount);
            note.velocity = (i64::from(note.velocity) + delta).clamp(1, 127) as u8;
        }
        if options.timing_ticks > 0 {
            let delta = deterministic_offset(&mut rng, options.timing_ticks);
            shift_note(note, delta, i16::from(note.pitch));
        }
    }
}

fn note_expression_channel(note: &MidiNote) -> u8 {
    note.expression
        .as_ref()
        .and_then(|expression| expression.channel)
        .unwrap_or(0)
}

fn merge_expression_curve(
    first: &[NoteExpressionPoint],
    second: &[NoteExpressionPoint],
) -> Vec<NoteExpressionPoint> {
    let mut points: Vec<_> = first.iter().chain(second.iter()).cloned().collect();
    points.sort_by_key(|point| point.tick);
    let mut merged = Vec::new();
    for point in points {
        push_note_expression_point(&mut merged, point.tick, point.value);
    }
    merged
}

fn expression_value_at(points: &[NoteExpressionPoint], tick: i64) -> Option<u16> {
    if let Some(exact) = points.iter().find(|point| point.tick == tick) {
        return Some(exact.value);
    }
    if let Some(next) = points.iter().find(|point| point.tick > tick) {
        let prev = points.iter().rfind(|point| point.tick < tick)?;
        let span = i128::from(next.tick) - i128::from(prev.tick);
        if span <= 0 {
            return Some(prev.value);
        }
        let offset = i128::from(tick) - i128::from(prev.tick);
        let delta = i128::from(next.value) - i128::from(prev.value);
        return Some(
            (i128::from(prev.value) + delta * offset / span).clamp(0, i128::from(u16::MAX)) as u16,
        );
    }
    points.last().map(|point| point.value)
}

fn glued_curve_mergeable(
    first: &[NoteExpressionPoint],
    second: &[NoteExpressionPoint],
    offset: i64,
) -> bool {
    if first.is_empty() {
        // A neutral first curve adds no stored point; a second curve shifted
        // to its onset stays unambiguous because events() synthesizes the
        // neutral onset at tick 0.
        return true;
    }
    let starts_at_onset =
        |points: &[NoteExpressionPoint]| points.first().is_some_and(|point| point.tick == 0);
    if !starts_at_onset(first) || !starts_at_onset(second) {
        return false;
    }
    // The merged curve must keep every point of the first note before the
    // join unchanged. A first curve that reaches beyond the join cannot be
    // merged without interleaving; at the join boundary the first note's
    // value must equal the second note's onset value, otherwise linear
    // interpolation would alter the pre-join trajectory.
    if first.iter().any(|point| point.tick > offset) {
        return false;
    }
    let Some(second_onset) = second.first() else {
        return false;
    };
    expression_value_at(first, offset) == Some(second_onset.value)
}

fn expression_is_neutral(expression: &crate::model::NoteExpression) -> bool {
    expression.pitch.iter().all(|point| point.value == 8192)
        && expression.pressure.iter().all(|point| point.value == 0)
        && expression.timbre.iter().all(|point| point.value == 64)
}

fn can_merge_glued_expression(first: &MidiNote, second: &MidiNote, offset: i64) -> bool {
    let (a, b) = match (first.expression.as_ref(), second.expression.as_ref()) {
        (None, None) => return true,
        // A missing expression starts its half neutral. Keeping an explicit
        // curve across that boundary would let its last value leak into the
        // second note, so non-neutral presence mismatches stay unmerged.
        (Some(a), None) => return expression_is_neutral(a),
        (None, Some(b)) => return expression_is_neutral(b),
        (Some(a), Some(b)) => (a, b),
    };
    glued_curve_mergeable(&a.pitch, &b.pitch, offset)
        && glued_curve_mergeable(&a.pressure, &b.pressure, offset)
        && glued_curve_mergeable(&a.timbre, &b.timbre, offset)
}

fn merge_glued_expression(first: &mut MidiNote, second: &MidiNote, offset: i64, length: i64) {
    let shifted = second.expression.as_ref().map(|expression| {
        let shift = |points: &[NoteExpressionPoint]| {
            points
                .iter()
                .map(|point| NoteExpressionPoint {
                    tick: point.tick.saturating_add(offset),
                    value: point.value,
                })
                .collect::<Vec<_>>()
        };
        NoteExpression {
            channel: expression.channel,
            pitch: shift(&expression.pitch),
            pressure: shift(&expression.pressure),
            timbre: shift(&expression.timbre),
        }
    });
    let merged = match (first.expression.take(), shifted) {
        (None, None) => None,
        (Some(expression), None) | (None, Some(expression)) => Some(expression),
        (Some(a), Some(b)) => Some(NoteExpression {
            channel: a.channel.or(b.channel),
            pitch: merge_expression_curve(&a.pitch, &b.pitch),
            pressure: merge_expression_curve(&a.pressure, &b.pressure),
            timbre: merge_expression_curve(&a.timbre, &b.timbre),
        }),
    };
    first.expression = merged.map(|expression| expression.cropped(0, length));
}

pub fn glue_adjacent(notes: &mut Vec<MidiNote>, selection: Option<&BTreeSet<usize>>) {
    let mut order = selected_indices(notes, selection);
    order.sort_by_key(|&index| {
        (
            notes[index].pitch,
            notes[index].muted,
            note_expression_channel(&notes[index]),
            notes[index].start,
            index,
        )
    });
    let mut remove = vec![false; notes.len()];
    let mut previous: Option<usize> = None;
    for index in order {
        if let Some(first) = previous
            && notes[first].pitch == notes[index].pitch
            && notes[first].muted == notes[index].muted
            && note_expression_channel(&notes[first]) == note_expression_channel(&notes[index])
            && note_end(&notes[first]) >= notes[index].start.ticks()
        {
            let end = note_end(&notes[first]).max(note_end(&notes[index]));
            let length = end.saturating_sub(notes[first].start.ticks()).max(1);
            let offset = notes[index]
                .start
                .ticks()
                .saturating_sub(notes[first].start.ticks());
            let second = notes[index].clone();
            if !can_merge_glued_expression(&notes[first], &second, offset) {
                // Missing/delayed member curves cannot be represented by
                // simply merging stored points without changing note state.
                // Leave both notes independent instead of leaking a bend or
                // introducing a cross-join ramp.
                previous = Some(index);
                continue;
            }
            notes[first].duration = MusicalTime::from_ticks(length);
            notes[first].velocity = notes[first].velocity.max(second.velocity);
            merge_glued_expression(&mut notes[first], &second, offset, length);
            remove[index] = true;
        } else {
            previous = Some(index);
        }
    }
    let mut deleted = remove.into_iter();
    notes.retain(|_| !deleted.next().unwrap_or(false));
}

pub fn chord_stamp(
    start: MusicalTime,
    root: u8,
    kind: ChordKind,
    inversion: usize,
    duration: MusicalTime,
    velocity: u8,
    scale: Option<ScaleDefinition>,
) -> Vec<MidiNote> {
    let intervals = kind.intervals();
    let inversion = inversion % intervals.len();
    let root = root.min(127);
    let root = i16::from(scale.map_or(root, |scale| nearest_in_scale(root, scale)));
    let mut pitches = vec![root];
    for (index, &interval) in intervals.iter().enumerate().skip(1) {
        let preferred = root + i16::from(interval);
        let low = pitches[index - 1] + 1;
        let high = root + 11;
        let pitch = (low..=high)
            .rev()
            .filter(|pitch| {
                scale.is_none_or(|scale| scale.contains_midi_note(pitch.rem_euclid(12) as u8))
            })
            .filter(|&pitch| {
                (pitch + 1..=high)
                    .filter(|p| {
                        scale.is_none_or(|scale| scale.contains_midi_note(p.rem_euclid(12) as u8))
                    })
                    .count()
                    >= intervals.len() - index - 1
            })
            .min_by_key(|pitch| pitch.abs_diff(preferred));
        let Some(pitch) = pitch else {
            return Vec::new();
        };
        pitches.push(pitch);
    }
    for pitch in &mut pitches[..inversion] {
        *pitch += 12;
    }
    pitches.rotate_left(inversion);
    let excess = (pitches.last().copied().unwrap_or(127) - 127).max(0);
    let octave_shift = ((excess + 11) / 12) * 12;
    pitches
        .into_iter()
        .map(|pitch| MidiNote {
            expression: None,
            step: Default::default(),
            pitch: (pitch - octave_shift) as u8,
            start,
            duration,
            velocity,
            muted: false,
        })
        .collect()
}

/// Euclid's bucket sequence uses a phase convention that makes Euclid(3, 8)
/// `x..x..x.` at rotation zero, which is convenient for drum-grid editing.
pub fn euclidean_rhythm(pulses: usize, steps: usize, rotation: usize) -> Vec<bool> {
    if steps == 0 || pulses == 0 {
        return vec![false; steps];
    }
    let pulses = pulses.min(steps);
    (0..steps)
        .map(|index| {
            let rotate = rotation % steps;
            let source = if index >= rotate {
                index - rotate
            } else {
                steps - (rotate - index)
            };
            (source as u128 * pulses as u128) % (steps as u128) < pulses as u128
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EuclideanNotePattern {
    pub start: MusicalTime,
    pub pitch: u8,
    pub duration: MusicalTime,
    pub velocity: u8,
    pub pulses: usize,
    pub steps: usize,
    pub rotation: usize,
    pub step_ticks: i64,
}

pub fn euclidean_notes(pattern: EuclideanNotePattern) -> Vec<MidiNote> {
    euclidean_rhythm(pattern.pulses, pattern.steps, pattern.rotation)
        .into_iter()
        .enumerate()
        .filter(|(_, hit)| *hit)
        .map(|(index, _)| MidiNote {
            expression: None,
            step: Default::default(),
            pitch: pattern.pitch,
            start: MusicalTime::from_ticks(
                pattern
                    .start
                    .ticks()
                    .saturating_add((index as i64).saturating_mul(pattern.step_ticks.max(1))),
            ),
            duration: pattern.duration,
            velocity: pattern.velocity,
            muted: false,
        })
        .collect()
}

const PITCH_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

pub fn chord_name(notes: &[MidiNote]) -> Option<String> {
    let bass = notes.iter().map(|note| note.pitch).min()? % 12;
    let mask = notes
        .iter()
        .fold(0_u16, |mask, note| mask | (1 << (note.pitch % 12)));
    for root in std::iter::once(bass).chain((0..12).filter(|&root| root != bass)) {
        for kind in ChordKind::ALL {
            let shape = kind.intervals().iter().fold(0_u16, |mask, &interval| {
                mask | (1 << ((root + interval) % 12))
            });
            if mask == shape {
                let name = format!("{} {}", PITCH_NAMES[root as usize], kind.label());
                return Some(if bass == root {
                    name
                } else {
                    format!("{name}/{}", PITCH_NAMES[bass as usize])
                });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(pitch: u8, start: i64, duration: i64) -> MidiNote {
        MidiNote {
            expression: None,
            step: Default::default(),
            pitch,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(duration),
            velocity: 100,
            muted: false,
        }
    }

    #[test]
    fn quantize_strength_moves_halfway_and_swing_offsets_odd_grid() {
        let mut notes = [note(60, 700, 200)];
        quantize(
            &mut notes,
            None,
            QuantizeSettings {
                grid_ticks: 960,
                strength_percent: 50,
                swing_percent: 50,
                ..Default::default()
            },
        );
        assert_eq!(notes[0].start.ticks(), 830);
        assert_eq!(notes[0].duration.ticks(), 200);

        let mut swung = [note(62, 1_420, 100)];
        quantize(
            &mut swung,
            None,
            QuantizeSettings {
                grid_ticks: 960,
                swing_percent: 75,
                ..Default::default()
            },
        );
        assert_eq!(swung[0].start.ticks(), 1_200);
    }

    #[test]
    fn shared_grid_respects_swing_phase_and_the_clip_start() {
        let mut notes = [note(60, 109, 1_100)];
        let settings = QuantizeSettings {
            grid_ticks: PPQ,
            swing_percent: 75,
            part: QuantizePart::Both,
            ..Default::default()
        };
        quantize_on_grid(&mut notes, None, settings, PPQ / 2, |_| 120.0);
        assert_eq!(notes[0].start.ticks(), 3 * PPQ / 4);
        assert_eq!(note_end(&notes[0]) + PPQ / 2, 2 * PPQ);
    }

    #[test]
    fn quantize_parts_and_humanize_use_endpoint_tempo_without_crossing() {
        let input = [note(60, 700, 500), note(64, 945, 5)];
        let mut notes = input.clone();
        let settings = QuantizeSettings {
            grid_ticks: 960,
            part: QuantizePart::Ends,
            ..Default::default()
        };
        quantize(&mut notes, None, settings);
        assert_eq!(notes[0], note(60, 700, 260));
        assert_eq!(notes[1], note(64, 945, 15));
        quantize(
            &mut notes,
            None,
            QuantizeSettings {
                part: QuantizePart::Both,
                ..settings
            },
        );
        assert_eq!(notes[0], note(60, 960, 1));
        assert_eq!(notes[1], note(64, 960, 1));

        let settings = QuantizeSettings {
            part: QuantizePart::Starts,
            humanize_after_ms: 10.0,
            ..settings
        };
        let mut humanized = input.clone();
        quantize_at_tempo(&mut humanized, Some(&BTreeSet::from([0])), settings, |_| {
            180.0
        });
        assert!(humanized[0].start.ticks().abs_diff(960) <= 29);
        assert_eq!(humanized[1], input[1]);
        let mut a = input.clone();
        let mut b = input;
        quantize(&mut a, None, settings);
        quantize(&mut b, None, settings);
        assert_eq!(a, b);
        quantize(
            &mut b,
            None,
            QuantizeSettings {
                strength_percent: 0,
                humanize_after_ms: 0.0,
                ..settings
            },
        );
        assert_eq!(a, b);
    }

    #[test]
    fn legato_and_length_tools_are_bounded() {
        let mut notes = [
            note(60, 0, 100),
            note(63, 0, 120),
            note(64, 500, 100),
            note(67, 900, 100),
        ];
        legato(&mut notes, None);
        assert_eq!(notes[0].duration.ticks(), 500);
        assert_eq!(notes[1].duration.ticks(), 500);
        assert_eq!(notes[2].duration.ticks(), 400);
        assert_eq!(notes[3].duration.ticks(), 100);
        set_length(&mut notes, None, 240);
        assert!(notes.iter().all(|note| note.duration.ticks() == 240));
        scale_length(&mut notes, None, 1, 2);
        assert!(notes.iter().all(|note| note.duration.ticks() == 120));
    }

    #[test]
    fn strum_flams_and_chop_have_expected_positions() {
        let mut notes = vec![note(60, 0, 960), note(64, 0, 960), note(67, 0, 960)];
        strum(&mut notes, None, 120, StrumDirection::Up, 1.0);
        assert_eq!(
            notes.iter().map(|n| n.start.ticks()).collect::<Vec<_>>(),
            vec![0, 60, 120]
        );
        flam(
            &mut notes,
            Some(&[2].into_iter().collect()),
            2,
            30,
            50,
            FlamDirection::Before,
        );
        assert_eq!(notes.len(), 5);
        assert_eq!(
            &notes[3..],
            &[
                MidiNote {
                    velocity: 50,
                    ..note(67, 90, 30)
                },
                MidiNote {
                    velocity: 25,
                    ..note(67, 60, 30)
                },
            ]
        );
        chop(&mut notes, Some(&[0].into_iter().collect()), 2);
        assert_eq!(notes.len(), 6);
        let mut short = vec![note(60, 30, 7), note(61, 40, 2)];
        chop(&mut short, None, 3);
        assert_eq!(
            short,
            vec![
                note(60, 30, 3),
                note(60, 33, 2),
                note(60, 35, 2),
                note(61, 40, 1),
                note(61, 41, 1)
            ]
        );
    }

    #[test]
    fn strum_down_curves_each_chord_independently() {
        let mut notes = [
            note(60, 60, 100),
            note(64, 60, 100),
            note(67, 60, 100),
            note(60, 120, 100),
            note(67, 120, 100),
            note(71, 240, 100),
        ];
        strum(&mut notes, None, 40, StrumDirection::Down, 2.0);
        assert_eq!(
            notes.map(|note| note.start.ticks()),
            [100, 70, 60, 160, 120, 240]
        );
    }

    #[test]
    fn reverse_invert_and_glue_preserve_note_invariants() {
        let mut notes = vec![note(60, 0, 240), note(60, 240, 240), note(64, 960, 120)];
        reverse(&mut notes, Some(&[0, 1].into_iter().collect()));
        assert_eq!(notes[0].start.ticks(), 240);
        invert(&mut notes, Some(&[2].into_iter().collect()), 60);
        assert_eq!(notes[2].pitch, 56);
        glue_adjacent(&mut notes, Some(&[0, 1].into_iter().collect()));
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].duration.ticks(), 480);
        let mut chain = vec![note(60, 0, 120), note(60, 120, 120), note(60, 240, 120)];
        chain.push(MidiNote {
            muted: true,
            ..note(60, 360, 120)
        });
        glue_adjacent(&mut chain, None);
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0], note(60, 0, 360));
        assert!(chain[1].muted);
    }

    #[test]
    fn glue_rejects_missing_and_delayed_member_curves_that_would_leak_expression() {
        use crate::model::{NoteExpression, NoteExpressionPoint};
        let member =
            |pitch: Vec<NoteExpressionPoint>, pressure: Vec<NoteExpressionPoint>| NoteExpression {
                channel: Some(1),
                pitch,
                pressure,
                ..Default::default()
            };
        let mut bent = note(60, 0, 240);
        bent.expression = Some(member(
            vec![NoteExpressionPoint {
                tick: 0,
                value: 9000,
            }],
            Vec::new(),
        ));
        let mut pressure_only = note(60, 240, 240);
        pressure_only.expression = Some(member(
            Vec::new(),
            vec![NoteExpressionPoint { tick: 0, value: 60 }],
        ));
        let mut notes = vec![bent.clone(), pressure_only.clone()];
        glue_adjacent(&mut notes, None);
        assert_eq!(
            notes,
            vec![bent.clone(), pressure_only],
            "bent note + same-channel pressure-only note must not silently lose the neutral pitch onset"
        );

        let mut delayed = note(60, 0, 240);
        delayed.expression = Some(member(
            vec![NoteExpressionPoint {
                tick: 120,
                value: 10_000,
            }],
            Vec::new(),
        ));
        let mut notes = vec![bent.clone(), delayed.clone()];
        glue_adjacent(&mut notes, None);
        assert_eq!(
            notes,
            vec![bent, delayed],
            "bent note + same-channel delayed pitch point must not introduce a cross-join ramp"
        );

        let neutral = note(60, 0, 240);
        let mut neutral_with_expression = neutral;
        neutral_with_expression.expression = Some(NoteExpression {
            channel: Some(1),
            ..Default::default()
        });
        let mut delayed_second = note(60, 240, 240);
        delayed_second.expression = Some(member(
            vec![NoteExpressionPoint {
                tick: 120,
                value: 10_000,
            }],
            Vec::new(),
        ));
        let mut notes = vec![neutral_with_expression, delayed_second];
        glue_adjacent(&mut notes, None);
        assert_eq!(
            notes.len(),
            1,
            "neutral first note + delayed second merges safely"
        );
        let pitch = &notes[0].expression.as_ref().unwrap().pitch;
        assert_eq!(pitch.len(), 1);
        assert_eq!(pitch[0].tick, 360);
        assert_eq!(pitch[0].value, 10_000);
    }

    #[test]
    fn glue_rejects_explicit_curves_that_change_pre_join_trajectory() {
        use crate::model::{NoteExpression, NoteExpressionPoint};
        let mut first = note(60, 0, 240);
        first.expression = Some(NoteExpression {
            channel: Some(1),
            pitch: vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 8192,
                },
                NoteExpressionPoint {
                    tick: 240,
                    value: 9000,
                },
            ],
            ..Default::default()
        });
        let mut conflicting = note(60, 240, 240);
        conflicting.expression = Some(NoteExpression {
            channel: Some(1),
            pitch: vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 10_000,
                },
                NoteExpressionPoint {
                    tick: 240,
                    value: 11_000,
                },
            ],
            ..Default::default()
        });
        let mut notes = vec![first.clone(), conflicting.clone()];
        glue_adjacent(&mut notes, None);
        assert_eq!(
            notes,
            vec![first.clone(), conflicting],
            "Glue must not change the first note's pitch trajectory before the join"
        );

        let mut compatible = note(60, 240, 240);
        compatible.expression = Some(NoteExpression {
            channel: Some(1),
            pitch: vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 9000,
                },
                NoteExpressionPoint {
                    tick: 240,
                    value: 10_000,
                },
            ],
            ..Default::default()
        });
        let mut notes = vec![first.clone(), compatible];
        glue_adjacent(&mut notes, None);
        assert_eq!(notes.len(), 1);
        let expected = first.expression.as_ref().unwrap().events(480);
        let actual = notes[0].expression.as_ref().unwrap().events(480);
        assert_eq!(
            actual
                .iter()
                .filter(|(tick, _)| *tick < 240)
                .collect::<Vec<_>>(),
            expected
                .iter()
                .filter(|(tick, _)| *tick < 240)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn glue_preserves_equal_value_boundary_anchor() {
        use crate::model::{NoteExpression, NoteExpressionPoint};
        let mut first = note(60, 0, 240);
        first.expression = Some(NoteExpression {
            channel: Some(1),
            pitch: vec![NoteExpressionPoint {
                tick: 0,
                value: 8192,
            }],
            ..Default::default()
        });
        let mut second = note(60, 240, 240);
        second.expression = Some(NoteExpression {
            channel: Some(1),
            pitch: vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 8192,
                },
                NoteExpressionPoint {
                    tick: 240,
                    value: 12_288,
                },
            ],
            ..Default::default()
        });
        let mut notes = vec![first.clone(), second];
        glue_adjacent(&mut notes, None);
        assert_eq!(notes.len(), 1);
        let merged = notes[0].expression.as_ref().unwrap();
        assert_eq!(
            merged.pitch,
            vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 8192
                },
                NoteExpressionPoint {
                    tick: 240,
                    value: 8192
                },
                NoteExpressionPoint {
                    tick: 480,
                    value: 12_288
                },
            ],
            "the equal-value join anchor must survive to preserve the earlier hold"
        );
        let before = first
            .expression
            .as_ref()
            .unwrap()
            .events(480)
            .into_iter()
            .filter(|(tick, _)| *tick < 240)
            .collect::<Vec<_>>();
        let after = merged
            .events(480)
            .into_iter()
            .filter(|(tick, _)| *tick < 240)
            .collect::<Vec<_>>();
        assert_eq!(after, before, "pre-join hold trajectory changed");
    }

    #[test]
    fn glue_rejects_conflicting_master_channel_pressure_trajectories() {
        use crate::model::{NoteExpression, NoteExpressionPoint};
        let mut first = note(60, 0, 240);
        first.expression = Some(NoteExpression {
            channel: None,
            pressure: vec![NoteExpressionPoint { tick: 0, value: 20 }],
            ..Default::default()
        });
        let mut second = note(60, 240, 240);
        second.expression = Some(NoteExpression {
            channel: None,
            pressure: vec![NoteExpressionPoint {
                tick: 0,
                value: 100,
            }],
            ..Default::default()
        });
        let mut notes = vec![first.clone(), second.clone()];
        glue_adjacent(&mut notes, None);
        assert_eq!(
            notes,
            vec![first, second],
            "Glue must not ramp master-channel poly pressure before the join"
        );
    }

    #[test]
    fn glue_preserves_member_channels_and_merges_same_channel_expression() {
        use crate::model::{NoteExpression, NoteExpressionPoint};
        let expression = |channel, from, to| NoteExpression {
            channel: Some(channel),
            pitch: vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: from,
                },
                NoteExpressionPoint {
                    tick: 240,
                    value: to,
                },
            ],
            ..Default::default()
        };
        let mut first = note(60, 0, 240);
        first.expression = Some(expression(1, 8192, 9000));
        let mut second = note(60, 240, 240);
        second.expression = Some(expression(1, 9000, 11_000));
        let mut notes = vec![first.clone(), second];
        glue_adjacent(&mut notes, None);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].duration.ticks(), 480);
        let merged = notes[0].expression.as_ref().unwrap();
        assert_eq!(merged.channel, Some(1));
        assert_eq!(
            merged.pitch,
            vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 8192
                },
                NoteExpressionPoint {
                    tick: 240,
                    value: 9000,
                },
                NoteExpressionPoint {
                    tick: 480,
                    value: 11_000,
                },
            ]
        );
        let original_before_join = first
            .expression
            .as_ref()
            .unwrap()
            .events(480)
            .into_iter()
            .filter(|(tick, _)| *tick < 240)
            .collect::<Vec<_>>();
        let merged_before_join = merged
            .events(480)
            .into_iter()
            .filter(|(tick, _)| *tick < 240)
            .collect::<Vec<_>>();
        assert_eq!(merged_before_join, original_before_join);

        let mut channel_one = note(60, 0, 240);
        channel_one.expression = Some(expression(1, 8192, 9000));
        let mut channel_two = note(60, 120, 240);
        channel_two.expression = Some(expression(2, 8000, 7000));
        let mut separate = vec![channel_one.clone(), channel_two.clone()];
        glue_adjacent(&mut separate, None);
        assert_eq!(separate, vec![channel_one.clone(), channel_two]);

        let mut overlapping = vec![channel_one, {
            let mut later = note(60, 120, 240);
            later.expression = Some(expression(1, 7000, 6000));
            later
        }];
        let before_overlap = overlapping.clone();
        glue_adjacent(&mut overlapping, None);
        assert_eq!(
            overlapping, before_overlap,
            "overlapping explicit curves that reach past the join stay separate"
        );
    }

    #[test]
    fn scale_transpose_wraps_by_degrees_and_randomize_is_reproducible() {
        let scale = ScaleDefinition::new(crate::PitchClass::C, crate::ScaleMode::Major);
        let mut notes = [note(60, 0, 100)];
        transpose_in_scale(&mut notes, None, 2, scale);
        assert_eq!(notes[0].pitch, 64);
        transpose_in_scale(&mut notes, None, 6, scale);
        assert_eq!(notes[0].pitch, 74);
        transpose_in_scale(&mut notes, None, -8, scale);
        assert_eq!(notes[0].pitch, 60);
        let mut a = [note(60, 0, 100), note(64, 20, 100)];
        let mut b = a.clone();
        let options = RandomizeOptions {
            pitch_range: Some((60, 72)),
            velocity_amount: 8,
            timing_ticks: 12,
            scale: Some(scale),
            seed: 99,
        };
        randomize(&mut a, None, options);
        randomize(&mut b, None, options);
        assert_eq!(a, b);
        assert!(a.iter().all(|note| scale.contains_midi_note(note.pitch) && (60..=72).contains(&note.pitch)));
        assert_eq!(nearest_in_scale(61, scale), 60);
    }

    #[test]
    fn arpeggio_chord_and_euclid_generators_match_contract() {
        let chord_notes = [note(60, 0, 960), note(64, 0, 960), note(67, 0, 960)];
        let notes = arpeggiate(&chord_notes, 120, 50, ArpeggioPattern::UpDown, 1).unwrap();
        assert_eq!(
            notes.iter().map(|n| n.start.ticks()).collect::<Vec<_>>(),
            vec![0, 120, 240, 360, 480, 600, 720, 840]
        );
        assert_eq!(
            notes.iter().map(|note| note.pitch).collect::<Vec<_>>(),
            [60, 64, 67, 64, 60, 64, 67, 64]
        );
        assert!(notes.iter().all(|note| note.duration.ticks() == 60));
        assert_eq!(
            arpeggiate(&chord_notes, 120, 50, ArpeggioPattern::Up, 1).unwrap()[3].pitch,
            60
        );
        assert_eq!(
            arpeggiate(&chord_notes, 120, 50, ArpeggioPattern::Down, 1).unwrap()[0].pitch,
            67
        );
        let random = || arpeggiate(&chord_notes, 120, 50, ArpeggioPattern::Random, 7);
        assert_eq!(random(), random());
        assert!(arpeggiate(&[note(60, 0, i64::MAX)], 1, 75, ArpeggioPattern::Up, 0).is_none());
        let chord = chord_stamp(
            MusicalTime::ZERO,
            60,
            ChordKind::Minor7,
            0,
            MusicalTime::from_ticks(960),
            90,
            None,
        );
        assert_eq!(
            chord.iter().map(|n| n.pitch).collect::<Vec<_>>(),
            vec![60, 63, 67, 70]
        );
        assert_eq!(
            euclidean_rhythm(3, 8, 0),
            vec![true, false, false, true, false, false, true, false]
        );
        assert_eq!(
            euclidean_rhythm(3, 8, 1),
            vec![false, true, false, false, true, false, false, true]
        );
        assert_eq!(
            euclidean_rhythm(5, 16, 0)
                .into_iter()
                .filter(|&hit| hit)
                .count(),
            5
        );
        assert_eq!(
            euclidean_notes(EuclideanNotePattern {
                start: MusicalTime::ZERO,
                pitch: 36,
                duration: MusicalTime::from_ticks(120),
                velocity: 100,
                pulses: 3,
                steps: 8,
                rotation: 0,
                step_ticks: 120,
            })
            .len(),
            3
        );
    }

    #[test]
    fn chord_stamp_preserves_voice_count_in_key_and_at_the_midi_ceiling() {
        let scale = ScaleDefinition::new(crate::PitchClass::C, crate::ScaleMode::Major);
        let stamp = |root, inversion, scale| {
            chord_stamp(
                MusicalTime::ZERO,
                root,
                ChordKind::Minor7,
                inversion,
                MusicalTime::from_ticks(960),
                90,
                scale,
            )
            .into_iter()
            .map(|note| note.pitch)
            .collect::<Vec<_>>()
        };
        assert_eq!(stamp(62, 1, Some(scale)), [65, 69, 72, 74]);
        let fitted = stamp(60, 2, Some(scale));
        assert_eq!(fitted.len(), 4);
        assert!(fitted.iter().all(|&pitch| scale.contains_midi_note(pitch)));
        let high = stamp(127, 3, None);
        assert_eq!(high.len(), 4);
        assert!(high.windows(2).all(|pair| pair[0] < pair[1]) && high[3] <= 127);
    }

    #[test]
    fn movement_duplication_and_velocity_math_are_bounded() {
        let mut notes = [note(60, 120, 120), note(64, 300, 240)];
        assert_eq!(duplicate_offset(notes.iter()), 420);
        assert_eq!(duplicate_offset([].iter()), 0);
        shift_note(&mut notes[0], -200, 140);
        assert_eq!(notes[0], note(127, 0, 120));
        assert_eq!(
            (
                velocity_percent(10),
                velocity_percent(50),
                velocity_percent(90)
            ),
            (13, 64, 114)
        );
        assert_eq!(clamp_velocity(f32::NAN), 100);
        let base = [(0, 40), (1, 60)];
        assert_eq!(velocities_offset(&base, -60.0), [(0, 1), (1, 1)]);
        assert_eq!(velocities_scaled(&base, 2.0), [(0, 80), (1, 120)]);
        assert_eq!(velocities_contrast(&base, 0.5), [(0, 45), (1, 55)]);
        assert_eq!(
            velocities_ramp(&[(0, 10), (1, 20)], 5, 15),
            [(0, 5), (1, 15)]
        );
        assert_eq!(velocities_random(&[0], 150, 200, 0), [(0, 127)]);
        assert_eq!(ticks_for_ms(60.0, 120.0), 115);
    }

    #[test]
    fn expression_curves_crop_and_scale_with_note_edits() {
        use crate::model::{NoteExpression, NoteExpressionPoint};
        let mut original = note(60, 0, 960);
        original.expression = Some(NoteExpression {
            channel: Some(2),
            pitch: vec![
                NoteExpressionPoint { tick: 0, value: 0 },
                NoteExpressionPoint {
                    tick: 960,
                    value: 960,
                },
            ],
            pressure: vec![
                NoteExpressionPoint { tick: 0, value: 10 },
                NoteExpressionPoint {
                    tick: 960,
                    value: 20,
                },
            ],
            timbre: vec![
                NoteExpressionPoint { tick: 0, value: 30 },
                NoteExpressionPoint {
                    tick: 960,
                    value: 40,
                },
            ],
        });

        let mut chopped = vec![original.clone()];
        chop(&mut chopped, None, 4);
        assert_eq!(chopped.len(), 4);
        assert_eq!(
            chopped[1].expression.as_ref().unwrap().pitch,
            vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 240,
                },
                NoteExpressionPoint {
                    tick: 240,
                    value: 480,
                },
            ]
        );
        assert_eq!(
            chopped[3]
                .expression
                .as_ref()
                .unwrap()
                .pressure
                .last()
                .unwrap(),
            &NoteExpressionPoint {
                tick: 240,
                value: 20,
            }
        );

        let mut scaled = vec![original.clone()];
        scale_length(&mut scaled, None, 2, 1);
        assert_eq!(scaled[0].duration.ticks(), 1920);
        assert_eq!(
            scaled[0]
                .expression
                .as_ref()
                .unwrap()
                .timbre
                .last()
                .unwrap(),
            &NoteExpressionPoint {
                tick: 1920,
                value: 40,
            }
        );

        let mut flammed = vec![original.clone()];
        flam(&mut flammed, None, 1, 120, 0, FlamDirection::After);
        assert_eq!(flammed.len(), 2);
        assert_eq!(flammed[1].duration.ticks(), 120);
        assert_eq!(
            flammed[1]
                .expression
                .as_ref()
                .unwrap()
                .pitch
                .last()
                .unwrap(),
            &NoteExpressionPoint {
                tick: 120,
                value: 120,
            }
        );

        let arpeggiated = arpeggiate(&[original.clone()], 240, 50, ArpeggioPattern::Up, 1).unwrap();
        assert_eq!(arpeggiated[0].duration.ticks(), 120);
        assert_eq!(
            arpeggiated[0]
                .expression
                .as_ref()
                .unwrap()
                .pressure
                .last()
                .unwrap(),
            &NoteExpressionPoint {
                tick: 120,
                value: 11,
            }
        );

        let mut shortened = vec![original];
        set_length(&mut shortened, None, 480);
        assert_eq!(
            shortened[0]
                .expression
                .as_ref()
                .unwrap()
                .timbre
                .last()
                .unwrap(),
            &NoteExpressionPoint {
                tick: 480,
                value: 35,
            }
        );
    }

    #[test]
    fn glue_preserves_master_pressure_trajectory_across_absent_expression() {
        use crate::model::{NoteExpression, NoteExpressionPoint};
        fn pressure_trajectory(notes: &[MidiNote]) -> Vec<u8> {
            let end = notes
                .iter()
                .map(|note| note.start.ticks().max(0) + note.duration.ticks().max(0))
                .max()
                .unwrap_or(0) as usize;
            let mut out = vec![0_u8; end];
            for note in notes {
                let start = note.start.ticks().max(0) as usize;
                let duration = note.duration.ticks().max(0);
                let events = note
                    .expression
                    .as_ref()
                    .map_or_else(Vec::new, |expression| expression.events(duration));
                let mut pressure = 0_u8;
                let mut index = 0;
                for offset in 0..duration {
                    while index < events.len() && events[index].0 <= offset {
                        if let crate::model::NoteExpressionKind::Pressure(value) = events[index].1 {
                            pressure = value;
                        }
                        index += 1;
                    }
                    if let Some(slot) = out.get_mut(start + offset as usize) {
                        *slot = pressure;
                    }
                }
            }
            out
        }
        let pressure = |value| {
            Some(NoteExpression {
                channel: None,
                pressure: vec![NoteExpressionPoint { tick: 0, value }],
                ..Default::default()
            })
        };
        let first = MidiNote {
            expression: pressure(90),
            ..note(60, 0, 240)
        };
        let second = note(60, 240, 240);
        let before = pressure_trajectory(&[first.clone(), second.clone()]);
        let mut notes = vec![first, second];
        glue_adjacent(&mut notes, None);
        assert_eq!(
            pressure_trajectory(&notes),
            before,
            "explicit pressure must not continue into an unexpressed second note"
        );

        let first = note(60, 0, 240);
        let second = MidiNote {
            expression: pressure(90),
            ..note(60, 240, 240)
        };
        let before = pressure_trajectory(&[first.clone(), second.clone()]);
        let mut notes = vec![first, second];
        glue_adjacent(&mut notes, None);
        assert_eq!(
            pressure_trajectory(&notes),
            before,
            "an unexpressed first note must stay neutral before an explicit second note"
        );
    }

    #[test]
    fn chord_detection_names_major_and_seventh_shapes() {
        let major = [note(60, 0, 100), note(64, 0, 100), note(67, 0, 100)];
        assert_eq!(chord_name(&major).as_deref(), Some("C major"));
        let seventh = [
            note(60, 0, 100),
            note(64, 0, 100),
            note(67, 0, 100),
            note(70, 0, 100),
        ];
        assert_eq!(chord_name(&seventh).as_deref(), Some("C dominant 7"));
        let inversion = [note(60, 0, 100), note(64, 0, 100), note(69, 0, 100)];
        assert_eq!(chord_name(&inversion).as_deref(), Some("A minor/C"));
        assert_eq!(chord_name(&inversion[..2]), None);
    }
}
