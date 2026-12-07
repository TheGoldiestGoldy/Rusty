// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved state for the native DRUM RACK and SAMPLER devices.
//!
//! These are data only. The audio engine turns them into realtime voices in
//! `daw-engine` and the UI edits them. Every field has a serde default so the
//! format can grow without breaking saved projects.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::groove::{GrooveGrid, SWING_STRAIGHT};

/// Sentinel `BuiltinInstrument::bank` for the 16-pad drum rack.
pub const DRUM_RACK_BANK: &str = "drum-rack";
/// Sentinel `BuiltinInstrument::bank` for the single-sample keyboard sampler.
pub const SAMPLER_BANK: &str = "sampler";

/// Number of pads in a drum rack (a 4 x 4 grid).
pub const DRUM_PADS: usize = 16;
/// MIDI note of pad 1 (C2 in Rusty's MIDI 60 = C4 naming; GM kick). Pads are chromatic.
pub const DRUM_FIRST_NOTE: u8 = 36;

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

/// One drum pad.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DrumPad {
    /// MIDI note that triggers this pad.
    pub note: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<SampleRef>,
    /// Plays only this span of `sample` (sliced loops). `None` plays it all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<PadRegion>,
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

impl DrumPad {
    pub fn empty(note: u8) -> Self {
        Self {
            note,
            sample: None,
            region: None,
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

/// Saved drum rack: 16 pads plus the factory kit it was loaded from, if any.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DrumRackState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<String>,
    pub pads: Vec<DrumPad>,
}

impl Default for DrumRackState {
    fn default() -> Self {
        Self {
            kit: None,
            pads: (0..DRUM_PADS)
                .map(|index| DrumPad::empty(DRUM_FIRST_NOTE + index as u8))
                .collect(),
        }
    }
}

impl DrumRackState {
    /// The pad a MIDI note triggers, if any.
    pub fn pad_for_note(&self, note: u8) -> Option<usize> {
        self.pads.iter().position(|pad| pad.note == note)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rack_is_sixteen_chromatic_pads_from_c1() {
        let rack = DrumRackState::default();
        assert_eq!(rack.pads.len(), DRUM_PADS);
        assert_eq!(rack.pad_for_note(36), Some(0));
        assert_eq!(rack.pad_for_note(51), Some(15));
        assert_eq!(rack.pad_for_note(52), None);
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
