// SPDX-License-Identifier: GPL-3.0-or-later
//! Drum kits recorded from real drums. The hits are CC0 recordings that are
//! part of the program, so these kits work without installing a content pack.
//! `assets/drums/*/ATTRIBUTION.md` names the players and the source files.

use crate::audio_file::decode_embedded;
use crate::graph::{Source, StereoFrame};

pub(crate) struct RecordedKit {
    pub name: &'static str,
    pub summary: &'static str,
    /// Voice name and MIDI note, in pad order.
    pub voices: &'static [(&'static str, u8)],
    /// The FLAC file of each voice, in the same order.
    hits: &'static [&'static [u8]],
}

macro_rules! recorded_kit {
    ($name:literal, $summary:literal, $folder:literal, $($note:literal $voice:literal $file:literal),+ $(,)?) => {
        RecordedKit {
            name: $name,
            summary: $summary,
            voices: &[$(($voice, $note)),+],
            hits: &[$(include_bytes!(concat!("../assets/drums/", $folder, "/", $file, ".flac"))),+],
        }
    };
}

pub(crate) const BIG_RUSTY: RecordedKit = recorded_kit!(
    "Big Rusty Drums",
    "Recorded kit: big 24 inch kick, open toms and washy cymbals",
    "big-rusty",
    36 "Kick" "kick",
    37 "Sidestick" "sidestick",
    38 "Snare" "snare",
    39 "Rimshot" "rimshot",
    40 "Brush Snare" "brush-snare",
    41 "Low Tom" "low-tom",
    42 "Closed Hat" "closed-hat",
    43 "Mid Tom" "mid-tom",
    44 "Pedal Hat" "pedal-hat",
    45 "High Tom" "high-tom",
    46 "Open Hat" "open-hat",
    47 "Ride Bell" "ride-bell",
    48 "Floor Tom" "floor-tom",
    49 "Crash" "crash",
    50 "Stack" "stack",
    51 "Ride" "ride",
);

pub(crate) const VIRTUOSITY: RecordedKit = recorded_kit!(
    "Virtuosity Drums",
    "Recorded kit: warm jazz drums played by Austin McMahon",
    "virtuosity",
    36 "Kick" "kick",
    37 "Cross-stick" "cross-stick",
    38 "Snare" "snare",
    39 "Stickshot" "stickshot",
    40 "Snare Off" "snare-off",
    41 "Low Tom" "low-tom",
    42 "Closed Hat" "closed-hat",
    43 "Tom Rim" "tom-rim",
    44 "Pedal Hat" "pedal-hat",
    45 "High Tom" "high-tom",
    46 "Open Hat" "open-hat",
    47 "Ride Bell" "ride-bell",
    48 "Flat Ride" "flat-ride",
    49 "Crash" "crash",
    50 "Sizzle" "sizzle",
    51 "Ride" "ride",
);

pub(crate) fn recorded_kit(name: &str) -> Option<&'static RecordedKit> {
    const KITS: [&RecordedKit; 2] = [&BIG_RUSTY, &VIRTUOSITY];
    KITS.into_iter().find(|kit| kit.name == name)
}

impl RecordedKit {
    /// Decode one hit at `sample_rate`. Allocates; never call it on the audio thread.
    pub(crate) fn decode(&self, voice: &str, sample_rate: u32) -> Option<Vec<StereoFrame>> {
        let at = self.voices.iter().position(|(name, _)| *name == voice)?;
        match decode_embedded(self.hits[at], "flac", sample_rate) {
            Ok(Source::Samples { frames, .. }) => Some(frames.to_vec()),
            _ => None,
        }
    }
}
