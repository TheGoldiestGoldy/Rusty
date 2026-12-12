// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved state for the native DRUM RACK and SAMPLER devices.
//!
//! These are data only. The audio engine turns them into realtime voices in
//! `daw-engine` and the UI edits them. Every field has a serde default so the
//! format can grow without breaking saved projects.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::groove::{GrooveGrid, SWING_STRAIGHT};

/// Sentinel `BuiltinInstrument::bank` for the drum rack.
pub const DRUM_RACK_BANK: &str = "drum-rack";
/// Sentinel `BuiltinInstrument::bank` for the single-sample keyboard sampler.
pub const SAMPLER_BANK: &str = "sampler";

/// Number of pads in one drum rack bank (a 4 x 4 grid).
pub const DRUM_PADS: usize = 16;
/// MIDI note of pad 1 (C2 in Rusty's MIDI 60 = C4 naming; GM kick). Pads are chromatic.
pub const DRUM_FIRST_NOTE: u8 = 36;

pub const DRUM_BANKS: usize = 4;
pub const DRUM_TOTAL_PADS: usize = DRUM_BANKS * DRUM_PADS;
pub const DRUM_LAYERS: usize = 4;
pub const DRUM_LAYER_OFFSET_RATE: u32 = 48_000;

/// Bank A is the original rack. Banks B through D use the next MIDI notes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrumBank {
    #[default]
    A,
    B,
    C,
    D,
}

impl DrumBank {
    pub const ALL: [Self; DRUM_BANKS] = [Self::A, Self::B, Self::C, Self::D];

    pub const fn note(self, slot: usize) -> Option<u8> {
        if slot < DRUM_PADS {
            Some(DRUM_FIRST_NOTE + (self as usize * DRUM_PADS + slot) as u8)
        } else {
            None
        }
    }

    pub const fn from_note(note: u8) -> Option<(Self, usize)> {
        let Some(index) = note.checked_sub(DRUM_FIRST_NOTE) else {
            return None;
        };
        let index = index as usize;
        if index < DRUM_TOTAL_PADS {
            Some((Self::ALL[index / DRUM_PADS], index % DRUM_PADS))
        } else {
            None
        }
    }
}

/// Where a pad's or sampler's audio comes from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SampleRef {
    /// An audio file on disk, decoded off the audio thread.
    File { path: PathBuf },
    /// A voice synthesized in memory by `daw_engine::drum_synth` from a
    /// factory kit. No sample data is stored or bundled.
    Factory { kit: String, voice: String },
    /// A file inside an installed factory content pack, by pack id and the
    /// file's path relative to the pack folder. Resolved against the content
    /// root when loaded, so projects never store a machine-specific path.
    Content { pack: String, path: String },
}

impl SampleRef {
    pub fn label(&self) -> String {
        match self {
            Self::File { path } => path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
            Self::Factory { voice, .. } => voice.clone(),
            Self::Content { path, .. } => std::path::Path::new(path)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone()),
        }
    }

    /// The file this reference reads, if it is a file at all. Content refs
    /// resolve against the current content root.
    pub fn file_path(&self) -> Option<PathBuf> {
        match self {
            Self::File { path } => Some(path.clone()),
            Self::Factory { .. } => None,
            Self::Content { pack, path } => crate::content::resolve_content_path(pack, path),
        }
    }
}

fn unity() -> f32 {
    1.0
}

fn straight_swing_pct() -> f32 {
    SWING_STRAIGHT
}

fn is_straight_pct(value: &f32) -> bool {
    *value == SWING_STRAIGHT
}

fn is_sixteenth(grid: &GrooveGrid) -> bool {
    *grid == GrooveGrid::Sixteenth
}

/// A span of a pad's sample: the pad plays only these frames. Lets "Slice to
/// Drum Rack" point every pad at one shared source file instead of writing a
/// WAV per slice. Frames are counted at `rate` (the project rate the slice was
/// cut at) and rescaled when the project rate differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PadRegion {
    pub start_frame: u64,
    pub end_frame: u64,
    pub rate: u32,
}

impl PadRegion {
    /// The region as `start..end` frame indices at `target_rate`, clipped to a
    /// buffer of `len` frames. Never panics; an empty span returns `0..0`.
    pub fn frame_range(&self, target_rate: u32, len: usize) -> std::ops::Range<usize> {
        let scale = if self.rate == 0 || target_rate == 0 {
            1.0
        } else {
            f64::from(target_rate) / f64::from(self.rate)
        };
        let start = ((self.start_frame as f64 * scale).round() as usize).min(len);
        let end = ((self.end_frame as f64 * scale).round() as usize).clamp(start, len);
        start..end
    }
}

/// How the four optional layer slots respond to a note.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrumLayerMode {
    #[default]
    Stack,
    VelocitySplit,
}

const fn first_velocity() -> u8 {
    1
}

const fn last_velocity() -> u8 {
    127
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DrumLayer {
    pub sample: SampleRef,
    #[serde(default = "unity")]
    pub gain: f32,
    #[serde(default)]
    pub tune_st: f32,
    /// Offset in frames at the fixed 48 kHz reference rate.
    #[serde(default)]
    pub start_frame: u64,
    #[serde(default = "first_velocity")]
    pub min_velocity: u8,
    #[serde(default = "last_velocity")]
    pub max_velocity: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DrumLayers {
    #[serde(default)]
    pub mode: DrumLayerMode,
    pub slots: [Option<DrumLayer>; DRUM_LAYERS],
}

impl DrumLayers {
    /// Stack all occupied slots, or choose the first matching velocity
    /// range in slot order so overlapping ranges have a stable winner.
    pub fn selected(&self, velocity: u8) -> impl Iterator<Item = &DrumLayer> {
        self.slots
            .iter()
            .flatten()
            .filter(move |layer| {
                self.mode == DrumLayerMode::Stack
                    || (layer.min_velocity..=layer.max_velocity).contains(&velocity)
            })
            .take(match self.mode {
                DrumLayerMode::Stack => DRUM_LAYERS,
                DrumLayerMode::VelocitySplit => 1,
            })
    }
}

/// One drum pad.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DrumPad {
    /// MIDI note that triggers this pad.
    pub note: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<SampleRef>,
    /// Explicit layers replace the original single sample when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<Box<DrumLayers>>,
    /// Plays only this span of `sample` (sliced loops). `None` plays it all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<PadRegion>,
    /// Linear fades in milliseconds of the playable sample, in playback order.
    #[serde(default, skip_serializing_if = "is_zero_ms")]
    pub fade_in_ms: u32,
    #[serde(default, skip_serializing_if = "is_zero_ms")]
    pub fade_out_ms: u32,
    /// Play the selected sample span backwards.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reversed: bool,
    /// Linear gain, 0..=2.
    #[serde(default = "unity")]
    pub gain: f32,
    /// -1 (left) ..= 1 (right).
    #[serde(default)]
    pub pan: f32,
    /// Pitch in semitones, -24..=24.
    #[serde(default)]
    pub tune_st: f32,
    /// Amplitude decay time in seconds; 0 plays the whole sample.
    #[serde(default)]
    pub decay_s: f32,
    /// Pads sharing a choke group cut each other off (open/closed hats).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choke: Option<u8>,
    #[serde(default)]
    pub muted: bool,
    /// This pad's own swing, 50 (straight) to 75, on the project swing
    /// scale. Above 50 it replaces the clip/project groove for this pad's
    /// notes; at 50 the pad follows the clip/project groove.
    #[serde(
        default = "straight_swing_pct",
        skip_serializing_if = "is_straight_pct"
    )]
    pub swing_percent: f32,
    /// Grid this pad's swing acts on.
    #[serde(default, skip_serializing_if = "is_sixteenth")]
    pub swing_grid: GrooveGrid,
}

fn is_zero_ms(ms: &u32) -> bool {
    *ms == 0
}

impl DrumPad {
    pub fn has_sample_edits(&self) -> bool {
        self.reversed || self.fade_in_ms != 0 || self.fade_out_ms != 0
    }

    pub fn fade_frames(&self, rate: u32, length: usize) -> [usize; 2] {
        [self.fade_in_ms, self.fade_out_ms].map(|ms| {
            ((u64::from(ms) * u64::from(rate))
                .div_ceil(1000)
                .min(length as u64)) as usize
        })
    }

    pub fn samples(&self) -> impl Iterator<Item = &SampleRef> {
        self.sample.iter().chain(
            self.layers
                .iter()
                .flat_map(|layers| layers.slots.iter().flatten().map(|layer| &layer.sample)),
        )
    }

    pub fn samples_mut(&mut self) -> impl Iterator<Item = &mut SampleRef> {
        self.sample
            .iter_mut()
            .chain(self.layers.iter_mut().flat_map(|layers| {
                layers
                    .slots
                    .iter_mut()
                    .flatten()
                    .map(|layer| &mut layer.sample)
            }))
    }

    pub fn audible_sample(&self) -> Option<&SampleRef> {
        match &self.layers {
            Some(layers) => layers
                .slots
                .iter()
                .flatten()
                .next()
                .map(|layer| &layer.sample),
            None => self.sample.as_ref(),
        }
    }

    pub fn empty(note: u8) -> Self {
        Self {
            note,
            sample: None,
            layers: None,
            region: None,
            fade_in_ms: 0,
            fade_out_ms: 0,
            reversed: false,
            gain: 1.0,
            pan: 0.0,
            tune_st: 0.0,
            decay_s: 0.0,
            choke: None,
            muted: false,
            swing_percent: SWING_STRAIGHT,
            swing_grid: GrooveGrid::Sixteenth,
        }
    }
}

type ExtraBanks = [Option<Box<[DrumPad; DRUM_PADS]>>; DRUM_BANKS - 1];

fn no_extra_banks(banks: &ExtraBanks) -> bool {
    banks.iter().all(Option::is_none)
}

/// Saved drum rack. The original `pads` field is Bank A.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DrumRackState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<String>,
    pub pads: Vec<DrumPad>,
    /// Banks B, C and D. Empty racks retain the old serialized shape.
    #[serde(default, skip_serializing_if = "no_extra_banks")]
    pub extra_banks: ExtraBanks,
    /// Physical slots 0–63 mapped to stable mixer track IDs.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub pad_outputs: std::collections::BTreeMap<u8, u64>,
}

impl Default for DrumRackState {
    fn default() -> Self {
        Self {
            kit: None,
            pads: (0..DRUM_PADS)
                .map(|index| DrumPad::empty(DRUM_FIRST_NOTE + index as u8))
                .collect(),
            extra_banks: ExtraBanks::default(),
            pad_outputs: Default::default(),
        }
    }
}

impl DrumRackState {
    pub fn output_track(&self, bank: DrumBank, slot: usize) -> Option<u64> {
        let index = bank.note(slot)? - DRUM_FIRST_NOTE;
        self.pad_outputs.get(&index).copied()
    }

    pub fn set_output_track(&mut self, bank: DrumBank, slot: usize, track: Option<u64>) {
        let Some(note) = bank.note(slot) else { return };
        let index = note - DRUM_FIRST_NOTE;
        match track {
            Some(id) => {
                self.pad_outputs.insert(index, id);
            }
            None => {
                self.pad_outputs.remove(&index);
            }
        }
    }

    pub fn all_pads(&self) -> impl Iterator<Item = &DrumPad> {
        self.pads.iter().chain(
            self.extra_banks
                .iter()
                .flatten()
                .flat_map(|bank| bank.iter()),
        )
    }

    pub fn all_pads_mut(&mut self) -> impl Iterator<Item = &mut DrumPad> {
        self.pads.iter_mut().chain(
            self.extra_banks
                .iter_mut()
                .flatten()
                .flat_map(|bank| bank.iter_mut()),
        )
    }

    /// Locate a legacy Bank A pad by its saved note.
    pub fn pad_for_note(&self, note: u8) -> Option<usize> {
        self.pads.iter().position(|pad| pad.note == note)
    }

    /// Return the saved pad. An unmaterialized slot is empty.
    pub fn pad(&self, bank: DrumBank, slot: usize) -> Option<&DrumPad> {
        match bank {
            DrumBank::A => self.pads.get(slot).filter(|_| slot < DRUM_PADS),
            _ => self.extra_banks[bank as usize - 1].as_deref()?.get(slot),
        }
    }

    /// Edit a pad, allocating an extra bank only on the first edit.
    pub fn pad_mut(&mut self, bank: DrumBank, slot: usize) -> Option<&mut DrumPad> {
        bank.note(slot)?;
        match bank {
            DrumBank::A => self.pads.get_mut(slot),
            _ => self.extra_banks[bank as usize - 1]
                .get_or_insert_with(|| {
                    Box::new(std::array::from_fn(|index| {
                        let note = DRUM_FIRST_NOTE + (bank as usize * DRUM_PADS + index) as u8;
                        DrumPad::empty(note)
                    }))
                })
                .get_mut(slot),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pad_sample_edits_are_omitted_at_defaults() {
        let pad = DrumPad::empty(36);
        let value = serde_json::to_value(&pad).unwrap();
        for field in ["fade_in_ms", "fade_out_ms", "reversed"] {
            assert!(value.get(field).is_none());
        }
        let reopened: DrumPad = serde_json::from_value(value).unwrap();
        assert_eq!(reopened, pad);
    }

    #[test]
    fn default_rack_is_sixteen_chromatic_pads_from_c1() {
        let rack = DrumRackState::default();
        assert_eq!(rack.pads.len(), DRUM_PADS);
        assert_eq!(rack.pad_for_note(36), Some(0));
        assert_eq!(rack.pad_for_note(51), Some(15));
        assert_eq!(rack.pad_for_note(52), None);
    }

    #[test]
    fn legacy_rack_keeps_its_shape_and_bank_a_note_mapping() {
        let rack: DrumRackState =
            serde_json::from_str(r#"{"kit":"legacy","pads":[{"note":36}]}"#).unwrap();
        assert_eq!(rack.pad_for_note(36), Some(0));
        assert_eq!(rack.pad(DrumBank::A, 0), Some(&DrumPad::empty(36)));
        let saved = serde_json::to_value(&rack).unwrap();
        assert!(saved.get("extra_banks").is_none());
        assert!(saved["pads"][0].get("layers").is_none());
    }

    #[test]
    fn bank_d_and_layers_round_trip_without_changing_other_banks() {
        let mut rack = DrumRackState::default();
        for bank in DrumBank::ALL {
            for slot in 0..DRUM_PADS {
                assert_eq!(
                    DrumBank::from_note(bank.note(slot).unwrap()),
                    Some((bank, slot))
                );
            }
        }
        assert_eq!(DrumBank::from_note(35), None);
        assert_eq!(DrumBank::from_note(100), None);
        let before = rack.clone();
        let pad = rack.pad_mut(DrumBank::D, 15).unwrap();
        assert_eq!(pad.note, 99);
        let layer = DrumLayer {
            sample: SampleRef::File {
                path: "soft.wav".into(),
            },
            gain: 0.25,
            tune_st: -2.0,
            start_frame: 160,
            min_velocity: 1,
            max_velocity: 80,
        };
        pad.layers = Some(Box::new(DrumLayers {
            mode: DrumLayerMode::VelocitySplit,
            slots: [
                Some(layer.clone()),
                Some(DrumLayer {
                    sample: SampleRef::File {
                        path: "hard.wav".into(),
                    },
                    min_velocity: 81,
                    max_velocity: 127,
                    ..layer
                }),
                None,
                None,
            ],
        }));
        let saved = serde_json::to_vec(&rack).unwrap();
        let reopened: DrumRackState = serde_json::from_slice(&saved).unwrap();
        assert_eq!(reopened, rack);
        for bank in [DrumBank::A, DrumBank::B, DrumBank::C] {
            for slot in 0..DRUM_PADS {
                assert_eq!(reopened.pad(bank, slot), before.pad(bank, slot));
            }
        }
        let layers = reopened
            .pad(DrumBank::D, 15)
            .unwrap()
            .layers
            .as_deref()
            .unwrap();
        assert_eq!(layers.selected(80).next().unwrap().sample.label(), "soft");
        assert_eq!(layers.selected(81).next().unwrap().sample.label(), "hard");
        let mut stacked = layers.clone();
        stacked.mode = DrumLayerMode::Stack;
        assert_eq!(stacked.selected(81).count(), 2);
    }

    #[test]
    fn pads_round_trip_with_file_and_factory_samples() {
        let mut rack = DrumRackState {
            kit: Some("Ember 808".into()),
            ..Default::default()
        };
        rack.pads[0].sample = Some(SampleRef::Factory {
            kit: "Ember 808".into(),
            voice: "Kick".into(),
        });
        rack.pads[1].sample = Some(SampleRef::File {
            path: "snare.wav".into(),
        });
        rack.pads[2].choke = Some(1);
        let text = serde_json::to_string(&rack).unwrap();
        assert_eq!(serde_json::from_str::<DrumRackState>(&text).unwrap(), rack);
        // Missing optional fields fall back to sensible defaults.
        let pad: DrumPad = serde_json::from_str(r#"{"note":40}"#).unwrap();
        assert_eq!(pad, DrumPad::empty(40));
    }

    #[test]
    fn pad_region_round_trips_is_omitted_when_unset_and_rescales() {
        let plain = serde_json::to_string(&DrumPad::empty(36)).unwrap();
        assert!(!plain.contains("region"));
        let mut pad = DrumPad::empty(36);
        pad.region = Some(PadRegion {
            start_frame: 1000,
            end_frame: 3000,
            rate: 48_000,
        });
        let text = serde_json::to_string(&pad).unwrap();
        assert_eq!(serde_json::from_str::<DrumPad>(&text).unwrap(), pad);
        let region = pad.region.unwrap();
        assert_eq!(region.frame_range(48_000, 10_000), 1000..3000);
        assert_eq!(region.frame_range(96_000, 10_000), 2000..6000);
        // Clipped to the buffer; an inverted or oversized span never panics.
        assert_eq!(region.frame_range(48_000, 2000), 1000..2000);
        assert_eq!(region.frame_range(48_000, 500), 500..500);
        let inverted = PadRegion {
            start_frame: 50,
            end_frame: 10,
            rate: 0,
        };
        assert_eq!(inverted.frame_range(48_000, 100), 50..50);
    }

    #[test]
    fn pad_swing_round_trips_through_save_and_old_projects_load_straight() {
        let mut rack = DrumRackState::default();
        rack.pads[6].swing_percent = 66.0;
        rack.pads[6].swing_grid = GrooveGrid::Eighth;
        let text = serde_json::to_string(&rack).unwrap();
        let back: DrumRackState = serde_json::from_str(&text).unwrap();
        assert_eq!(back, rack);
        assert_eq!(back.pads[6].swing_percent, 66.0);
        assert_eq!(back.pads[6].swing_grid, GrooveGrid::Eighth);
        // Straight pads write nothing new, so saved files stay as they were.
        let plain = serde_json::to_string(&DrumPad::empty(36)).unwrap();
        assert!(!plain.contains("swing"), "{plain}");
        // A pad saved before per-pad swing loads straight on 1/16.
        let old: DrumPad = serde_json::from_str(r#"{"note":42,"gain":0.8}"#).unwrap();
        assert_eq!(old.swing_percent, SWING_STRAIGHT);
        assert_eq!(old.swing_grid, GrooveGrid::Sixteenth);
    }
}
