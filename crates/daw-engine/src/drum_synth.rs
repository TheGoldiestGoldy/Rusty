// SPDX-License-Identifier: GPL-3.0-or-later
//! Factory drum voices synthesized in memory, so the DRUM RACK can ship kits
//! with no sample files and no sample licensing.
//!
//! Contract used by the DRUM RACK (keep these signatures stable):
//! - [`factory_kits`] lists kits; each names up to 16 voices with their MIDI
//!   notes (GM drum map where it applies).
//! - [`render_factory_voice`] renders one voice to a stereo one-shot at the
//!   project sample rate. It allocates and must run off the audio thread.
//!
//! Kits are coloured variations of one original voice engine in
//! [`crate::native::drums`]; every kit fills all 16 pads (GM notes 36-51).

use crate::graph::StereoFrame;
use crate::native::drums::{DrumKitTone, DrumVoice, render_drum_voice};

/// A factory kit: a name plus `(voice name, MIDI note)` pairs in pad order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FactoryKit {
    pub name: &'static str,
    pub voices: &'static [(&'static str, u8)],
}

/// Every voice of the full 16-pad layout, GM notes 36 to 51.
const FULL_KIT: &[(&str, u8)] = &[
    ("Kick", 36),
    ("Rim", 37),
    ("Snare", 38),
    ("Clap", 39),
    ("Snare B", 40),
    ("Low Tom", 41),
    ("Closed Hat", 42),
    ("Mid Tom", 43),
    ("Pedal Hat", 44),
    ("High Tom", 45),
    ("Open Hat", 46),
    ("Cowbell", 47),
    ("Conga", 48),
    ("Crash", 49),
    ("Shaker", 50),
    ("Ride", 51),
];

/// Kit name, its character and a one-line description for the Library.
const KIT_TONES: &[(&str, DrumKitTone, &str)] = &[
    (
        "Boom Kit",
        DrumKitTone::BOOM,
        "Deep analog kick, long tails, metallic hats",
    ),
    (
        "Punch Kit",
        DrumKitTone::PUNCH,
        "Short clicky kick, bright noisy hats, driven",
    ),
    (
        "Tight Kit",
        DrumKitTone::TIGHT,
        "Dry and short for minimal and techno",
    ),
    (
        "Dust Kit",
        DrumKitTone::DUST,
        "Crushed, dark and saturated lo-fi",
    ),
    (
        "Steel Kit",
        DrumKitTone::STEEL,
        "Distorted, ringing industrial metal",
    ),
];

const KITS: &[FactoryKit] = &[
    FactoryKit {
        name: "Boom Kit",
        voices: FULL_KIT,
    },
    FactoryKit {
        name: "Punch Kit",
        voices: FULL_KIT,
    },
    FactoryKit {
        name: "Tight Kit",
        voices: FULL_KIT,
    },
    FactoryKit {
        name: "Dust Kit",
        voices: FULL_KIT,
    },
    FactoryKit {
        name: "Steel Kit",
        voices: FULL_KIT,
    },
];

/// Every factory kit, in Library order.
pub fn factory_kits() -> &'static [FactoryKit] {
    KITS
}

/// One line describing a factory kit, for the Library and hover help.
pub fn factory_kit_summary(kit: &str) -> Option<&'static str> {
    KIT_TONES
        .iter()
        .find(|(name, _, _)| *name == kit)
        .map(|(_, _, summary)| *summary)
}

/// Whether a factory voice is a hi-hat, so the rack can put the hats in one
/// choke group by default.
pub fn factory_voice_is_hat(voice: &str) -> bool {
    DrumVoice::from_name(voice).is_some_and(DrumVoice::is_hat)
}

/// Render one factory voice. Returns `None` for an unknown kit or voice.
pub fn render_factory_voice(kit: &str, voice: &str, sample_rate: u32) -> Option<Vec<StereoFrame>> {
    if sample_rate == 0 {
        return None;
    }
    let factory = KITS.iter().find(|candidate| candidate.name == kit)?;
    factory.voices.iter().find(|(name, _)| *name == voice)?;
    let (_, tone, _) = KIT_TONES.iter().find(|(name, _, _)| *name == kit)?;
    Some(render_drum_voice(
        DrumVoice::from_name(voice)?,
        tone,
        sample_rate,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_factory_voice_renders_finite_audible_audio() {
        for kit in factory_kits() {
            assert!(kit.voices.len() <= 16, "{}", kit.name);
            for (voice, note) in kit.voices {
                assert!(*note <= 127);
                let frames = render_factory_voice(kit.name, voice, 48_000).unwrap();
                assert!(!frames.is_empty(), "{voice}");
                let peak = frames
                    .iter()
                    .map(|f| f.left.abs().max(f.right.abs()))
                    .fold(0.0_f32, f32::max);
                assert!(peak > 0.05 && peak <= 1.0, "{voice} peak {peak}");
                assert!(frames.iter().all(|f| f.left.is_finite()));
            }
        }
        assert!(render_factory_voice("Boom Kit", "Triangle", 48_000).is_none());
        assert!(
            KITS.iter()
                .all(|kit| factory_kit_summary(kit.name).is_some())
        );
        assert!(factory_voice_is_hat("Open Hat") && !factory_voice_is_hat("Kick"));
        assert!(render_factory_voice("Nope", "Kick", 48_000).is_none());
    }
}
