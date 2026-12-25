// SPDX-License-Identifier: GPL-3.0-or-later
//! Factory drum kits for the DRUM RACK. Most are synthesized in memory, with
//! no sample files; the recorded ones come from [`crate::recorded_drums`].
//!
//! Contract used by the DRUM RACK (keep these signatures stable):
//! - [`factory_kits`] lists kits; each names up to 16 voices with their MIDI
//!   notes (GM drum map where it applies).
//! - [`render_factory_voice`] renders one voice to a stereo one-shot at the
//!   project sample rate. It allocates and must run off the audio thread.
//!
//! Synthesized kits are coloured variations of one original voice engine in
//! [`crate::native::drums`]; every kit fills all 16 pads (GM notes 36-51).

use crate::graph::StereoFrame;
use crate::native::drums::{DrumKitTone, DrumVoice, render_drum_voice};
use crate::recorded_drums::{BIG_RUSTY, RecordedKit, VIRTUOSITY, recorded_kit};

/// A factory kit: a name plus `(voice name, MIDI note)` pairs in pad order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FactoryKit {
    pub name: &'static str,
    pub voices: &'static [(&'static str, u8)],
    /// Recorded from real drums instead of synthesized.
    pub recorded: bool,
}

impl FactoryKit {
    const fn synthesized(name: &'static str) -> Self {
        Self {
            name,
            voices: FULL_KIT,
            recorded: false,
        }
    }

    const fn recorded(kit: &RecordedKit) -> Self {
        Self {
            name: kit.name,
            voices: kit.voices,
            recorded: true,
        }
    }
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

// Native interpretations of the alpha.v2 rock, lo-fi, hip-hop and house
// recipes. The genre's kick fundamental and noise/click balance carry over.
const STUDIO_ROCK: DrumKitTone = DrumKitTone {
    kick_hz: 73.0,
    kick_sweep: 1.8,
    kick_decay: 0.72,
    kick_click: 0.55,
    snare_hz: 198.0,
    snare_noise: 0.56,
    snare_decay: 1.24,
    tom_tune: 1.12,
    tom_decay: 1.28,
    hat_decay: 1.24,
    metal: 0.44,
    cymbal_decay: 1.30,
    drive: 0.05,
    ..DrumKitTone::BOOM
};
const TAPE_ROOM: DrumKitTone = DrumKitTone {
    kick_hz: 53.0,
    kick_sweep: 1.6,
    kick_decay: 0.84,
    kick_click: 0.30,
    snare_hz: 172.0,
    snare_noise: 0.28,
    snare_decay: 1.05,
    tom_tune: 0.91,
    tom_decay: 1.25,
    hat_decay: 0.82,
    metal: 0.35,
    cymbal_decay: 0.85,
    drive: 0.18,
    lowpass_hz: 7_800.0,
    ..DrumKitTone::BOOM
};
const DRY_BREAK: DrumKitTone = DrumKitTone {
    kick_hz: 57.0,
    kick_sweep: 1.9,
    kick_decay: 1.02,
    kick_click: 0.32,
    snare_hz: 218.0,
    snare_noise: 0.24,
    snare_decay: 0.94,
    tom_tune: 1.03,
    tom_decay: 0.68,
    hat_decay: 0.72,
    metal: 0.48,
    cymbal_decay: 0.61,
    clap_decay: 0.67,
    drive: 0.06,
    ..DrumKitTone::BOOM
};
const LIVE_HOUSE: DrumKitTone = DrumKitTone {
    kick_hz: 60.0,
    kick_sweep: 2.3,
    kick_decay: 0.80,
    kick_click: 0.65,
    snare_hz: 207.0,
    snare_noise: 0.37,
    snare_decay: 0.71,
    tom_tune: 1.17,
    tom_decay: 0.89,
    hat_decay: 0.88,
    metal: 0.60,
    metal_tune: 1.16,
    cymbal_decay: 1.12,
    clap_decay: 1.23,
    drive: 0.04,
    ..DrumKitTone::BOOM
};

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
    (
        "Studio Rock",
        STUDIO_ROCK,
        "Bright kick, open snare and long cymbal tails",
    ),
    (
        "Tape Room",
        TAPE_ROOM,
        "Soft attack with warm, dark room tails",
    ),
    (
        "Dry Break",
        DRY_BREAK,
        "Round kick, dry snare and short cymbals",
    ),
    (
        "Live House",
        LIVE_HOUSE,
        "Firm click, bright hats and a long clap tail",
    ),
];

const KITS: &[FactoryKit] = &[
    FactoryKit::synthesized("Boom Kit"),
    FactoryKit::synthesized("Punch Kit"),
    FactoryKit::synthesized("Tight Kit"),
    FactoryKit::synthesized("Dust Kit"),
    FactoryKit::synthesized("Steel Kit"),
    FactoryKit::synthesized("Studio Rock"),
    FactoryKit::synthesized("Tape Room"),
    FactoryKit::synthesized("Dry Break"),
    FactoryKit::synthesized("Live House"),
    FactoryKit::recorded(&BIG_RUSTY),
    FactoryKit::recorded(&VIRTUOSITY),
];

/// Every factory kit, in Library order.
pub fn factory_kits() -> &'static [FactoryKit] {
    KITS
}

/// One line describing a factory kit, for the Library and hover help.
pub fn factory_kit_summary(kit: &str) -> Option<&'static str> {
    if let Some(recorded) = recorded_kit(kit) {
        return Some(recorded.summary);
    }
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
    if let Some(recorded) = recorded_kit(kit) {
        return recorded.decode(voice, sample_rate);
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
    fn acoustic_kit_kicks_have_distinct_native_tails_and_render_deterministically() {
        let mut lengths = Vec::new();
        for kit in &factory_kits()[5..9] {
            let kick = render_factory_voice(kit.name, "Kick", 48_000).unwrap();
            let repeat = render_factory_voice(kit.name, "Kick", 48_000).unwrap();
            assert!(
                kick.iter()
                    .zip(&repeat)
                    .all(|(a, b)| a.left == b.left && a.right == b.right)
            );
            assert!(!lengths.contains(&kick.len()), "{}", kit.name);
            lengths.push(kick.len());
        }
        assert_eq!(lengths.len(), 4);
    }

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
        assert!(render_factory_voice("Virtuosity Drums", "Rim", 48_000).is_none());
        assert!(
            KITS.iter()
                .all(|kit| factory_kit_summary(kit.name).is_some())
        );
        assert!(factory_voice_is_hat("Open Hat") && !factory_voice_is_hat("Kick"));
        assert!(render_factory_voice("Nope", "Kick", 48_000).is_none());
    }
}
