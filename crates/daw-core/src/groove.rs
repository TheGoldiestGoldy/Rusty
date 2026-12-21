// SPDX-License-Identifier: GPL-3.0-or-later
//! Groove and swing: non-destructive timing and accent templates for MIDI.
//!
//! The project carries one global swing (drum-machine convention: 50% is
//! straight, 66.7% is a triplet feel, 75% is the hardest swing) on a 1/8 or
//! 1/16 grid. A clip may override it with a template and an amount. Playback,
//! Session voices and offline export all call [`groove_clip_notes`], so they
//! hear the same timing; the stored notes never change until the user
//! commits the groove.
//!
//! Timing templates are a periodic time warp: grid point `i` moves to
//! `i + offset[i]` steps and positions between grid points are interpolated
//! linearly. Offsets keep grid points in order, so the warp is monotone and
//! notes never swap places or cross a template cycle. Note ends move with
//! their starts (length is kept). Templates are original definitions.
use crate::drum_rack::DrumRackState;
use crate::model::MidiNote;
use crate::time::{MusicalTime, PPQ, TempoMap};
use serde::{Deserialize, Serialize};

/// Straight timing on the swing scale.
pub const SWING_STRAIGHT: f32 = 50.0;
/// Hardest swing on the scale (off-beat at three quarters of the pair).
pub const SWING_MAX: f32 = 75.0;
/// Triplet feel (off-beat at two thirds of the pair).
pub const SWING_TRIPLET: f32 = 200.0 / 3.0;
/// Humanize at 100%: timing spread in milliseconds either way.
pub const HUMANIZE_MAX_MS: f32 = 20.0;
/// Humanize at 100%: velocity spread as a fraction either way.
pub const HUMANIZE_MAX_VELOCITY: f32 = 0.15;

/// Grid that the swing acts on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrooveGrid {
    Eighth,
    #[default]
    Sixteenth,
}

impl GrooveGrid {
    pub fn step_ticks(self) -> i64 {
        match self {
            Self::Eighth => PPQ / 2,
            Self::Sixteenth => PPQ / 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Eighth => "1/8",
            Self::Sixteenth => "1/16",
        }
    }
}

fn straight_swing() -> f32 {
    SWING_STRAIGHT
}

/// Project-wide swing. Older projects load with swing off.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GrooveSettings {
    /// Swing as a percentage, 50 (straight) to 75. Where the off-beat of
    /// each grid pair lands, as a share of the pair.
    #[serde(default = "straight_swing")]
    pub swing_percent: f32,
    #[serde(default)]
    pub grid: GrooveGrid,
}

impl Default for GrooveSettings {
    fn default() -> Self {
        Self {
            swing_percent: SWING_STRAIGHT,
            grid: GrooveGrid::Sixteenth,
        }
    }
}

impl GrooveSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Swing clamped to the 50..75 scale (NaN reads as straight).
    pub fn swing(&self) -> f32 {
        clamp_swing(self.swing_percent)
    }

    pub fn is_straight(&self) -> bool {
        self.swing() <= SWING_STRAIGHT + 1e-3
    }
}

fn clamp_swing(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(SWING_STRAIGHT, SWING_MAX)
    } else {
        SWING_STRAIGHT
    }
}

/// Per-clip groove template.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GrooveTemplate {
    /// No groove: this clip ignores the project swing.
    #[default]
    Straight,
    Swing8,
    Swing16,
    /// Triplet 1/16 shuffle with a downbeat accent.
    Shuffle,
    /// Off-beats ahead of the grid, accented 8th off-beat.
    Push,
    /// Laid back: everything but the beat drags behind it.
    Lazy,
    /// Seeded random timing and velocity.
    Humanize,
}

impl GrooveTemplate {
    pub const ALL: [Self; 7] = [
        Self::Straight,
        Self::Swing8,
        Self::Swing16,
        Self::Shuffle,
        Self::Push,
        Self::Lazy,
        Self::Humanize,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Straight => "STRAIGHT",
            Self::Swing8 => "SWING 8",
            Self::Swing16 => "SWING 16",
            Self::Shuffle => "SHUFFLE",
            Self::Push => "PUSH",
            Self::Lazy => "LAZY",
            Self::Humanize => "HUMANIZE",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Straight => "Plays this clip exactly on the grid, ignoring the project swing.",
            Self::Swing8 => "Delays every second 1/8 note; 100% is the hardest swing (75%).",
            Self::Swing16 => "Delays every second 1/16 note; 100% is the hardest swing (75%).",
            Self::Shuffle => "Triplet-feel 1/16 shuffle with accented beats.",
            Self::Push => "Pulls off-beat 1/16 notes slightly early and accents the 1/8 off-beat.",
            Self::Lazy => "Lets every note after the beat drag behind it, a little softer.",
            Self::Humanize => {
                "Nudges timing and velocity at random; the same seed always plays the same."
            }
        }
    }
}

fn full_amount() -> f32 {
    100.0
}

/// A clip's groove override. When present it wins over the project swing.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipGroove {
    #[serde(default)]
    pub template: GrooveTemplate,
    /// Template strength, 0..100%.
    #[serde(default = "full_amount")]
    pub amount_percent: f32,
    /// Humanize seed; the same seed always gives the same timing.
    #[serde(default)]
    pub seed: u32,
}

impl ClipGroove {
    pub fn new(template: GrooveTemplate, amount_percent: f32, seed: u32) -> Self {
        Self {
            template,
            amount_percent,
            seed,
        }
    }

    fn amount(&self) -> f32 {
        if self.amount_percent.is_finite() {
            self.amount_percent.clamp(0.0, 100.0) / 100.0
        } else {
            0.0
        }
    }

    /// Swing percentage a Swing 8/16 template plays at this amount.
    pub fn swing_equivalent(&self) -> f32 {
        SWING_STRAIGHT + (SWING_MAX - SWING_STRAIGHT) * self.amount()
    }
}

const MAX_CYCLE: usize = 4;

/// A resolved groove, ready to move notes. `None` from [`GroovePlan::resolve`]
/// means straight playback with the notes exactly as stored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroovePlan {
    step: i64,
    cycle: usize,
    /// Offset of each grid point in the cycle, in steps.
    offsets: [f64; MAX_CYCLE],
    /// Velocity multiplier of each grid point in the cycle.
    accents: [f32; MAX_CYCLE],
    /// Humanize: seed, timing spread (ms), velocity spread (fraction).
    humanize: Option<(u32, f32, f32)>,
}

impl GroovePlan {
    /// The groove a clip plays with: its own override, else the project swing.
    pub fn resolve(project: &GrooveSettings, clip: Option<&ClipGroove>) -> Option<Self> {
        match clip {
            Some(groove) => Self::from_template(groove),
            None => Self::swing(project.swing(), project.grid),
        }
    }

    /// Plain swing on `grid` at `swing_percent` (50..75).
    pub fn swing(swing_percent: f32, grid: GrooveGrid) -> Option<Self> {
        let swing = clamp_swing(swing_percent);
        if swing <= SWING_STRAIGHT + 1e-3 {
            return None;
        }
        Some(Self {
            step: grid.step_ticks(),
            cycle: 2,
            offsets: [0.0, f64::from(2.0 * swing / 100.0 - 1.0), 0.0, 0.0],
            accents: [1.0; MAX_CYCLE],
            humanize: None,
        })
    }

    fn from_template(groove: &ClipGroove) -> Option<Self> {
        let amount = groove.amount();
        if amount <= 1e-4 {
            return None;
        }
        let pattern = |offsets: [f64; MAX_CYCLE], accents: [f32; MAX_CYCLE]| Self {
            step: PPQ / 4,
            cycle: MAX_CYCLE,
            offsets: offsets.map(|o| o * f64::from(amount)),
            accents: accents.map(|a| 1.0 + (a - 1.0) * amount),
            humanize: None,
        };
        match groove.template {
            GrooveTemplate::Straight => None,
            GrooveTemplate::Swing8 => Self::swing(groove.swing_equivalent(), GrooveGrid::Eighth),
            GrooveTemplate::Swing16 => {
                Self::swing(groove.swing_equivalent(), GrooveGrid::Sixteenth)
            }
            GrooveTemplate::Shuffle => Some(pattern(
                [0.0, 1.0 / 3.0, 0.0, 1.0 / 3.0],
                [1.0, 0.82, 0.94, 0.82],
            )),
            GrooveTemplate::Push => {
                Some(pattern([0.0, -0.10, -0.12, -0.10], [1.0, 0.90, 1.10, 0.90]))
            }
            GrooveTemplate::Lazy => Some(pattern([0.0, 0.18, 0.12, 0.22], [1.0, 0.88, 0.94, 0.86])),
            GrooveTemplate::Humanize => Some(Self {
                step: PPQ / 4,
                cycle: 1,
                offsets: [0.0; MAX_CYCLE],
                accents: [1.0; MAX_CYCLE],
                humanize: Some((
                    groove.seed,
                    HUMANIZE_MAX_MS * amount,
                    HUMANIZE_MAX_VELOCITY * amount,
                )),
            }),
        }
    }

    fn position(&self, index: i64) -> f64 {
        let slot = index.rem_euclid(self.cycle as i64) as usize;
        index as f64 + self.offsets[slot]
    }

    /// Grid warp of an absolute tick.
    pub fn warp_tick(&self, tick: i64) -> i64 {
        let step = self.step.max(1);
        let index = tick.div_euclid(step);
        let frac = tick.rem_euclid(step) as f64 / step as f64;
        let a = self.position(index);
        let b = self.position(index + 1);
        ((a + (b - a) * frac) * step as f64).round() as i64
    }

    /// Accent of the grid point nearest to `tick`.
    fn accent(&self, tick: i64) -> f32 {
        let step = self.step.max(1);
        let nearest = (tick + step / 2).div_euclid(step);
        self.accents[nearest.rem_euclid(self.cycle as i64) as usize]
    }

    /// New absolute start tick and velocity for one note. `abs_tick` places
    /// the note on the song grid; `rel_tick` and `pitch` seed humanize so a
    /// clip keeps its feel when it moves.
    pub fn apply(
        &self,
        abs_tick: i64,
        rel_tick: i64,
        pitch: u8,
        velocity: u8,
        tempo: &TempoMap,
    ) -> (i64, u8) {
        let mut tick = self.warp_tick(abs_tick);
        let mut level = f32::from(velocity) * self.accent(abs_tick);
        if let Some((seed, ms, spread)) = self.humanize {
            let bpm = tempo
                .bpm_at(MusicalTime::from_ticks(abs_tick.max(0)))
                .unwrap_or(120.0);
            let ticks_per_ms = bpm * PPQ as f64 / 60_000.0;
            let (rt, rv) = humanize_noise(seed, rel_tick, pitch);
            tick += (f64::from(rt) * f64::from(ms) * ticks_per_ms).round() as i64;
            level *= 1.0 + rv * spread;
        }
        (tick, level.round().clamp(1.0, 127.0) as u8)
    }
}

fn note_noise_seed(seed: u64, tick: i64, pitch: u8) -> u64 {
    seed ^ (tick as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ u64::from(pitch).wrapping_mul(0xD1B5_4A32_D192_ED03)
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Two deterministic values in -1..1 from a seed and a note's identity.
fn humanize_noise(seed: u32, tick: i64, pitch: u8) -> (f32, f32) {
    let mut state = note_noise_seed(u64::from(seed), tick, pitch);
    let mut next = || ((splitmix64(&mut state) >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0;
    (next(), next())
}

fn passes_step_chance(note: &MidiNote, clip_seed: u64) -> bool {
    let probability = u64::from(note.step.probability);
    probability >= 100
        || (probability != 0 && {
            let mut state = note_noise_seed(
                clip_seed,
                note.step
                    .probability_seed_tick
                    .unwrap_or(note.start.ticks()),
                note.pitch,
            );
            splitmix64(&mut state) % 100 < probability
        })
}

/// Per-pitch swing plans from a drum rack's pads. A pad whose swing is
/// above straight plays its notes with its own plan, replacing the clip or
/// project groove for that pitch only; straight pads are absent and follow
/// the clip/project groove.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PitchGrooves {
    plans: Vec<(u8, GroovePlan)>,
}

impl PitchGrooves {
    /// The rack's swung pads, or None when every pad plays straight. If two
    /// pads share a note, the first one wins.
    pub fn from_drum_rack(rack: &DrumRackState) -> Option<Self> {
        let mut plans: Vec<(u8, GroovePlan)> = Vec::new();
        let mut seen = [false; 256];
        for bank in crate::drum_rack::DrumBank::ALL {
            for slot in 0..crate::DRUM_PADS {
                let Some(pad) = rack.pad(bank, slot) else {
                    continue;
                };
                let note = if bank == crate::drum_rack::DrumBank::A {
                    pad.note
                } else {
                    bank.note(slot).expect("slot is within the bank")
                };
                if std::mem::replace(&mut seen[usize::from(note)], true) {
                    continue;
                }
                if let Some(plan) = GroovePlan::swing(pad.swing_percent, pad.swing_grid) {
                    plans.push((note, plan));
                }
            }
        }
        (!plans.is_empty()).then_some(Self { plans })
    }

    /// The pad's own plan for `pitch`, or None to follow the clip groove.
    pub fn plan_for(&self, pitch: u8) -> Option<&GroovePlan> {
        self.plans
            .iter()
            .find(|(note, _)| *note == pitch)
            .map(|(_, plan)| plan)
    }
}

/// One playable note after groove, in clip-relative ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroovedNote {
    /// Index into the clip's `notes`.
    pub index: usize,
    pub pitch: u8,
    pub velocity: u8,
    pub start: i64,
    pub end: i64,
}

/// The notes a clip plays: muted, out-of-range and empty notes removed, the
/// groove applied, and every note kept inside `0..clip_ticks`. `origin` is
/// the clip's position on the song grid (0 for a Session clip).
///
/// `pitch` carries drum-pad swing: a pitch with its own plan uses it
/// instead of `plan`.
///
/// Same-pitch notes on the same MIDI channel never overlap after groove: a note that would still sound
/// when the next one of its pitch starts is shortened, so no NoteOff of an
/// earlier note can cut a later one and nothing double-triggers.
/// A playback caller supplies the stable clip ID as `clip_seed`. Editor
/// previews can omit it to show the timing of all authored hits.
pub fn groove_clip_notes(
    notes: &[MidiNote],
    clip_ticks: i64,
    origin: i64,
    plan: Option<&GroovePlan>,
    pitch: Option<&PitchGrooves>,
    tempo: &TempoMap,
    clip_seed: Option<u64>,
) -> Vec<GroovedNote> {
    let mut out: Vec<GroovedNote> = notes
        .iter()
        .enumerate()
        .filter(|(_, n)| {
            !n.muted
                && n.pitch <= 127
                && n.duration.ticks() > 0
                && (0..clip_ticks).contains(&n.start.ticks())
                && clip_seed.is_none_or(|seed| passes_step_chance(n, seed))
        })
        .map(|(index, n)| {
            let rel = n.start.ticks();
            let length = n.duration.ticks();
            let plan = pitch.and_then(|p| p.plan_for(n.pitch)).or(plan);
            let (start, velocity) = match plan {
                Some(plan) => {
                    let (abs, velocity) =
                        plan.apply(origin.saturating_add(rel), rel, n.pitch, n.velocity, tempo);
                    (abs.saturating_sub(origin), velocity)
                }
                None => (rel, n.velocity),
            };
            let offset = i64::from(n.step.offset_ticks).clamp(-PPQ / 2, PPQ / 2);
            let start = start.saturating_add(offset).clamp(0, clip_ticks - 1);
            let end = start.saturating_add(length).min(clip_ticks);
            GroovedNote {
                index,
                pitch: n.pitch,
                velocity,
                start,
                end,
            }
        })
        .collect();
    let grooved = plan.is_some() || pitch.is_some();
    if !grooved && !notes.iter().any(|note| note.step.offset_ticks != 0) {
        // Common un-grooved, unshifted clips need only the filtered mapping
        // above; avoid initializing/scanning the 128x16 ownership table.
        return out;
    }
    // Different MIDI member channels can hold the same pitch independently.
    let key = |n: &GroovedNote| {
        let channel = notes[n.index]
            .expression
            .as_ref()
            .and_then(|e| e.channel)
            .filter(|channel| *channel < 16)
            .unwrap_or(0);
        (n.pitch, channel)
    };
    let mut shifted = [[false; 16]; 128];
    for note in &out {
        let (pitch, channel) = key(note);
        shifted[usize::from(pitch)][usize::from(channel)] |=
            notes[note.index].step.offset_ticks != 0;
    }
    if grooved || shifted.iter().flatten().any(|value| *value) {
        let moved = |(pitch, channel): (u8, u8)| {
            grooved || shifted[usize::from(pitch)][usize::from(channel)]
        };
        out.sort_by_key(|n| (key(n), n.start, n.index));
        out.dedup_by(|later, kept| {
            key(later) == key(kept) && moved(key(later)) && later.start == kept.start
        });
        for i in 1..out.len() {
            if key(&out[i - 1]) == key(&out[i]) && moved(key(&out[i])) {
                out[i - 1].end = out[i - 1].end.min(out[i].start);
            }
        }
        out.sort_by_key(|n| (n.start, n.index));
    }
    out
}

/// Notes with the groove written into them (COMMIT GROOVE). Every note,
/// muted or not, moves by its grooved start and keeps its length; positions
/// stay inside the clip. Notes of a swung drum pad (in `pitch`) stay where
/// they are: the pad keeps swinging them at playback, so writing its swing
/// in as well would apply it twice.
pub fn commit_groove(
    notes: &[MidiNote],
    clip_ticks: i64,
    origin: i64,
    plan: &GroovePlan,
    pitch: Option<&PitchGrooves>,
    tempo: &TempoMap,
) -> Vec<MidiNote> {
    notes
        .iter()
        .map(|n| {
            let rel = n.start.ticks();
            if !(0..clip_ticks).contains(&rel)
                || pitch.is_some_and(|p| p.plan_for(n.pitch).is_some())
            {
                return n.clone();
            }
            let (abs, velocity) =
                plan.apply(origin.saturating_add(rel), rel, n.pitch, n.velocity, tempo);
            let start = abs.saturating_sub(origin).clamp(0, clip_ticks - 1);
            let mut step = n.step;
            if start != rel && step.probability < 100 {
                step.probability_seed_tick.get_or_insert(rel);
            }
            MidiNote {
                start: MusicalTime::from_ticks(start),
                velocity,
                step,
                ..n.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Tempo;

    fn note(pitch: u8, start: i64, length: i64) -> MidiNote {
        MidiNote {
            expression: None,
            step: Default::default(),
            pitch,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(length),
            velocity: 100,
            muted: false,
        }
    }

    fn map() -> TempoMap {
        TempoMap::new(Tempo::from_bpm(120.0).unwrap())
    }

    /// Sixteen 1/16 hi-hats over one bar.
    fn hats() -> Vec<MidiNote> {
        (0..16).map(|i| note(42, i * PPQ / 4, PPQ / 8)).collect()
    }

    #[test]
    fn swing_fifty_is_straight_and_changes_nothing() {
        let settings = GrooveSettings::default();
        assert!(settings.is_straight());
        assert!(GroovePlan::resolve(&settings, None).is_none());
        let notes = hats();
        let played = groove_clip_notes(&notes, 4 * PPQ, 0, None, None, &map(), None);
        for (n, p) in notes.iter().zip(&played) {
            assert_eq!(p.start, n.start.ticks());
            assert_eq!(p.end, n.start.ticks() + n.duration.ticks());
            assert_eq!(p.velocity, n.velocity);
        }
    }

    #[test]
    fn triplet_swing_moves_the_off_beat_sixteenth_by_a_third_of_a_step() {
        let step = PPQ / 4;
        for (percent, expected) in [(SWING_TRIPLET, step / 3), (66.0, (step * 32) / 100)] {
            let settings = GrooveSettings {
                swing_percent: percent,
                grid: GrooveGrid::Sixteenth,
            };
            let plan = GroovePlan::resolve(&settings, None).unwrap();
            let played = groove_clip_notes(&hats(), 4 * PPQ, 0, Some(&plan), None, &map(), None);
            for p in &played {
                let original = p.index as i64 * step;
                let shift = p.start - original;
                if p.index % 2 == 0 {
                    assert_eq!(shift, 0, "on-beat 1/16 stays");
                } else {
                    assert!(
                        (shift - expected).abs() <= 1,
                        "{percent}: {shift} vs {expected}"
                    );
                }
                assert_eq!(p.end - p.start, PPQ / 8, "length is kept");
            }
        }
        // 66% is, within a percent, a third of a step.
        let plan = GroovePlan::swing(66.0, GrooveGrid::Sixteenth).unwrap();
        let shift = plan.warp_tick(PPQ / 4) - PPQ / 4;
        assert!(((shift as f64) / (PPQ / 4) as f64 - 1.0 / 3.0).abs() < 0.015);
    }

    #[test]
    fn eighth_grid_swings_the_and_and_leaves_sixteenths_between() {
        let plan = GroovePlan::swing(75.0, GrooveGrid::Eighth).unwrap();
        assert_eq!(plan.warp_tick(0), 0);
        assert_eq!(plan.warp_tick(PPQ / 2), PPQ / 2 + PPQ / 4);
        assert_eq!(plan.warp_tick(PPQ), PPQ);
        // Monotone everywhere.
        let mut last = i64::MIN;
        for tick in -PPQ..4 * PPQ {
            let warped = plan.warp_tick(tick);
            assert!(warped >= last);
            last = warped;
        }
    }

    #[test]
    fn clip_override_wins_over_project_swing() {
        let project = GrooveSettings {
            swing_percent: 70.0,
            grid: GrooveGrid::Sixteenth,
        };
        let straight = ClipGroove::new(GrooveTemplate::Straight, 100.0, 0);
        assert!(GroovePlan::resolve(&project, Some(&straight)).is_none());
        let eighth = ClipGroove::new(GrooveTemplate::Swing8, 100.0, 0);
        let plan = GroovePlan::resolve(&project, Some(&eighth)).unwrap();
        assert_eq!(plan.warp_tick(PPQ / 4), PPQ / 4 + PPQ / 8, "1/8 grid, 75%");
        let project_plan = GroovePlan::resolve(&project, None).unwrap();
        assert_ne!(plan, project_plan);
        let zero = ClipGroove::new(GrooveTemplate::Shuffle, 0.0, 0);
        assert!(GroovePlan::resolve(&project, Some(&zero)).is_none());
    }

    #[test]
    fn templates_are_monotone_and_accent() {
        for template in GrooveTemplate::ALL {
            let groove = ClipGroove::new(template, 100.0, 7);
            let Some(plan) = GroovePlan::resolve(&GrooveSettings::default(), Some(&groove)) else {
                assert_eq!(template, GrooveTemplate::Straight);
                continue;
            };
            let mut last = i64::MIN;
            for tick in 0..8 * PPQ {
                let warped = plan.warp_tick(tick);
                assert!(warped >= last, "{template:?} at {tick}");
                last = warped;
            }
        }
        let shuffle = GroovePlan::resolve(
            &GrooveSettings::default(),
            Some(&ClipGroove::new(GrooveTemplate::Shuffle, 100.0, 0)),
        )
        .unwrap();
        let (_, beat) = shuffle.apply(0, 0, 42, 100, &map());
        let (_, off) = shuffle.apply(PPQ / 4, PPQ / 4, 42, 100, &map());
        assert!(beat > off);
        let push = GroovePlan::resolve(
            &GrooveSettings::default(),
            Some(&ClipGroove::new(GrooveTemplate::Push, 100.0, 0)),
        )
        .unwrap();
        assert!(push.warp_tick(PPQ / 4) < PPQ / 4, "push is early");
    }

    #[test]
    fn humanize_is_deterministic_with_its_seed() {
        let groove = ClipGroove::new(GrooveTemplate::Humanize, 100.0, 1234);
        let plan = GroovePlan::resolve(&GrooveSettings::default(), Some(&groove)).unwrap();
        let notes = hats();
        let a = groove_clip_notes(&notes, 4 * PPQ, 0, Some(&plan), None, &map(), None);
        let b = groove_clip_notes(&notes, 4 * PPQ, 0, Some(&plan), None, &map(), None);
        assert_eq!(a, b);
        // Moving the clip keeps its humanized feel.
        let moved = groove_clip_notes(&notes, 4 * PPQ, 16 * PPQ, Some(&plan), None, &map(), None);
        assert_eq!(a, moved);
        assert!(a.iter().any(|p| p.start != p.index as i64 * PPQ / 4));
        assert!(a.iter().any(|p| p.velocity != 100));
        // 20 ms at 120 BPM is 38.4 ticks.
        let max_ticks = (HUMANIZE_MAX_MS as f64 * 120.0 * PPQ as f64 / 60_000.0).ceil() as i64;
        for p in &a {
            let original = p.index as i64 * PPQ / 4;
            assert!((p.start - original).abs() <= max_ticks || p.start == 0);
            assert!((85..=115).contains(&p.velocity));
        }
        let other = ClipGroove::new(GrooveTemplate::Humanize, 100.0, 99);
        let plan2 = GroovePlan::resolve(&GrooveSettings::default(), Some(&other)).unwrap();
        assert_ne!(
            a,
            groove_clip_notes(&notes, 4 * PPQ, 0, Some(&plan2), None, &map(), None)
        );
    }

    #[test]
    fn grooved_notes_stay_inside_the_clip_and_never_overlap_one_pitch() {
        // Legato same-pitch notes pushed early must not overlap.
        let notes: Vec<_> = (0..8).map(|i| note(60, i * PPQ / 4, PPQ / 4)).collect();
        let push = GroovePlan::resolve(
            &GrooveSettings::default(),
            Some(&ClipGroove::new(GrooveTemplate::Push, 100.0, 0)),
        )
        .unwrap();
        let played = groove_clip_notes(&notes, 2 * PPQ, 0, Some(&push), None, &map(), None);
        assert_eq!(played.len(), 8, "no dropped notes");
        for pair in played.windows(2) {
            assert!(pair[0].end <= pair[1].start);
            assert!(pair[0].start < pair[0].end);
        }
        // A clip that ends on an off-beat: the swung last note stays inside.
        let clip = 3 * PPQ / 4 + 10;
        let swing = GroovePlan::swing(75.0, GrooveGrid::Sixteenth).unwrap();
        let last = groove_clip_notes(
            &[note(42, 3 * PPQ / 4, 5)],
            clip,
            0,
            Some(&swing),
            None,
            &map(),
            None,
        );
        assert_eq!(last.len(), 1);
        assert!(last[0].start < clip && last[0].end <= clip);
    }

    #[test]
    fn commit_writes_the_played_timing() {
        let plan = GroovePlan::swing(60.0, GrooveGrid::Sixteenth).unwrap();
        let notes = hats();
        let committed = commit_groove(&notes, 4 * PPQ, 0, &plan, None, &map());
        let played = groove_clip_notes(&notes, 4 * PPQ, 0, Some(&plan), None, &map(), None);
        for p in &played {
            assert_eq!(committed[p.index].start.ticks(), p.start);
            assert_eq!(committed[p.index].duration, notes[p.index].duration);
        }
    }

    #[test]
    fn groove_keeps_equal_pitches_on_distinct_channels() {
        let mut a = note(60, 0, PPQ);
        a.expression = Some(crate::model::NoteExpression {
            channel: Some(1),
            ..Default::default()
        });
        let mut b = a.clone();
        b.expression.as_mut().unwrap().channel = Some(2);
        let plan = GroovePlan::swing(60.0, GrooveGrid::Sixteenth).unwrap();
        let played = groove_clip_notes(&[a, b], 4 * PPQ, 0, Some(&plan), None, &map(), None);
        assert_eq!(played.len(), 2);
        assert_eq!(played[0].end, PPQ);
        assert_eq!(played[1].end, PPQ);
    }

    #[test]
    fn committing_groove_preserves_probability_hit_selection() {
        let plan = GroovePlan::swing(60.0, GrooveGrid::Sixteenth).unwrap();
        let mut notes = hats();
        for note in &mut notes {
            note.step.probability = 70;
        }
        let committed = commit_groove(&notes, 4 * PPQ, 0, &plan, None, &map());
        let committed: Vec<MidiNote> =
            serde_json::from_str(&serde_json::to_string(&committed).unwrap()).unwrap();
        let committed_again = commit_groove(&committed, 4 * PPQ, 0, &plan, None, &map());
        for seed in 0..100 {
            let before =
                groove_clip_notes(&notes, 4 * PPQ, 0, Some(&plan), None, &map(), Some(seed));
            let after = groove_clip_notes(&committed, 4 * PPQ, 0, None, None, &map(), Some(seed));
            assert_eq!(
                before.iter().map(|n| n.index).collect::<Vec<_>>(),
                after.iter().map(|n| n.index).collect::<Vec<_>>(),
                "seed {seed}"
            );
            let again =
                groove_clip_notes(&committed_again, 4 * PPQ, 0, None, None, &map(), Some(seed));
            assert_eq!(
                before.iter().map(|n| n.index).collect::<Vec<_>>(),
                again.iter().map(|n| n.index).collect::<Vec<_>>(),
                "second commit seed {seed}"
            );
        }
    }

    #[test]
    fn old_settings_load_straight() {
        let settings: GrooveSettings = serde_json::from_str("{}").unwrap();
        assert!(settings.is_straight());
        let clip: ClipGroove = serde_json::from_str(r#"{"template":"Lazy"}"#).unwrap();
        assert_eq!(clip.amount_percent, 100.0);
        let round: GrooveSettings = serde_json::from_str(
            &serde_json::to_string(&GrooveSettings {
                swing_percent: 61.5,
                grid: GrooveGrid::Eighth,
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(round.grid, GrooveGrid::Eighth);
        assert_eq!(round.swing_percent, 61.5);
    }

    /// Kick (36) and closed hat (42) on every 1/16 of a bar.
    fn kick_and_hats() -> Vec<MidiNote> {
        (0..16)
            .flat_map(|i| {
                [
                    note(36, i * PPQ / 4, PPQ / 8),
                    note(42, i * PPQ / 4, PPQ / 8),
                ]
            })
            .collect()
    }

    fn rack_with_hat_swing(percent: f32) -> DrumRackState {
        let mut rack = DrumRackState::default();
        let hat = rack.pad_for_note(42).unwrap();
        rack.pads[hat].swing_percent = percent;
        rack
    }

    fn starts(played: &[GroovedNote], pitch: u8) -> Vec<i64> {
        played
            .iter()
            .filter(|n| n.pitch == pitch)
            .map(|n| n.start)
            .collect()
    }

    #[test]
    fn pad_swing_moves_only_that_pads_offbeats() {
        let rack = rack_with_hat_swing(66.0);
        let pads = PitchGrooves::from_drum_rack(&rack).expect("hat pad swings");
        let notes = kick_and_hats();
        let played = groove_clip_notes(&notes, 4 * PPQ, 0, None, Some(&pads), &map(), None);
        let grid: Vec<i64> = (0..16).map(|i| i * PPQ / 4).collect();
        assert_eq!(starts(&played, 36), grid, "kick stays straight");
        let hats = starts(&played, 42);
        for (i, (hat, straight)) in hats.iter().zip(&grid).enumerate() {
            if i % 2 == 0 {
                assert_eq!(hat, straight);
            } else {
                // 66%: the off-beat lands 0.32 of a 1/16 late.
                assert_eq!(*hat, straight + (0.32 * (PPQ / 4) as f64).round() as i64);
            }
        }
    }

    #[test]
    fn straight_pads_follow_project_swing() {
        let project = GrooveSettings {
            swing_percent: 60.0,
            grid: GrooveGrid::Sixteenth,
        };
        let plan = GroovePlan::resolve(&project, None);
        let notes = kick_and_hats();
        let before = groove_clip_notes(&notes, 4 * PPQ, 0, plan.as_ref(), None, &map(), None);
        // A rack where every pad is straight adds nothing.
        assert!(PitchGrooves::from_drum_rack(&DrumRackState::default()).is_none());
        // With the hat pad swung, the straight kick still moves like before.
        let pads = PitchGrooves::from_drum_rack(&rack_with_hat_swing(70.0)).unwrap();
        let after = groove_clip_notes(&notes, 4 * PPQ, 0, plan.as_ref(), Some(&pads), &map(), None);
        assert_eq!(starts(&after, 36), starts(&before, 36));
        assert_ne!(
            starts(&after, 42),
            starts(&before, 42),
            "hat uses its own 70%"
        );
    }

    #[test]
    fn pad_swing_replaces_a_clip_template_and_nan_is_straight() {
        let humanize = ClipGroove::new(GrooveTemplate::Humanize, 100.0, 7);
        let plan = GroovePlan::resolve(&GrooveSettings::default(), Some(&humanize));
        let pads = PitchGrooves::from_drum_rack(&rack_with_hat_swing(60.0)).unwrap();
        let swing = GroovePlan::swing(60.0, GrooveGrid::Sixteenth);
        let notes = kick_and_hats();
        let mixed = groove_clip_notes(&notes, 4 * PPQ, 0, plan.as_ref(), Some(&pads), &map(), None);
        let swung = groove_clip_notes(&notes, 4 * PPQ, 0, swing.as_ref(), None, &map(), None);
        assert_eq!(starts(&mixed, 42), starts(&swung, 42));
        assert!(PitchGrooves::from_drum_rack(&rack_with_hat_swing(f32::NAN)).is_none());
    }

    #[test]
    fn commit_leaves_swung_pad_notes_to_the_pad() {
        let plan = GroovePlan::swing(60.0, GrooveGrid::Sixteenth).unwrap();
        let pads = PitchGrooves::from_drum_rack(&rack_with_hat_swing(66.0)).unwrap();
        let notes = kick_and_hats();
        let played = groove_clip_notes(&notes, 4 * PPQ, 0, Some(&plan), Some(&pads), &map(), None);
        let committed = commit_groove(&notes, 4 * PPQ, 0, &plan, Some(&pads), &map());
        // After the commit the clip is straight; the pad still swings.
        let replayed = groove_clip_notes(&committed, 4 * PPQ, 0, None, Some(&pads), &map(), None);
        assert_eq!(played, replayed);
    }
}
