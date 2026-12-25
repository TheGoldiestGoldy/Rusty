// SPDX-License-Identifier: GPL-3.0-or-later
//! Starting volumes for a drum kit: the balance an engineer would set on the
//! faders, so a kit sounds mixed as soon as it loads.
//!
//! Drum one-shots are all recorded or rendered near full scale, so at equal
//! gain a hi-hat is far too loud next to the kick, and two kits differ by more
//! than 10 dB. `drum_levels.json` holds the measured loudness and peak of each
//! known sample (`cargo run -p daw-engine --example measure_drum_levels`), and
//! [`kit_gains`] turns those into one gain per pad.

use std::collections::HashMap;
use std::sync::LazyLock;

use daw_core::{DrumPad, SampleRef};
use serde::{Deserialize, Serialize};

/// Loudness of the kick at full velocity, in LUFS over its loudest 100 ms.
/// Kits share it, so changing kits hardly changes how loud the beat is. It
/// leaves room for a kick, snare and crash that land together. Recorded drums
/// have sharper peaks, and one whose peaks reach the ceiling first is quieter.
const KICK_LUFS: f32 = -8.0;
/// No pad may peak above this at full velocity, in dBFS.
const PEAK_CEILING_DB: f32 = -1.0;
/// Highest gain a pad can store.
const MAX_GAIN: f32 = 2.0;

/// What a drum does in the mix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrumRole {
    Kick,
    Snare,
    SecondSnare,
    Clap,
    Rim,
    Tom,
    ClosedHat,
    PedalHat,
    OpenHat,
    Ride,
    Crash,
    Conga,
    Cowbell,
    Shaker,
    Percussion,
}

impl DrumRole {
    /// The role of a factory voice or of a content pack's pad role.
    pub fn named(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "kick" => Self::Kick,
            "snare" => Self::Snare,
            "snare b" | "snare off" | "brush snare" | "rimshot" | "stickshot" => Self::SecondSnare,
            "clap" => Self::Clap,
            "rim" | "sidestick" | "cross-stick" => Self::Rim,
            "tom" | "low tom" | "mid tom" | "high tom" | "floor tom" | "tom rim" => Self::Tom,
            "closed hat" => Self::ClosedHat,
            "pedal hat" => Self::PedalHat,
            "open hat" => Self::OpenHat,
            "ride" | "ride bell" | "flat ride" => Self::Ride,
            "crash" | "cymbal" | "sizzle" | "stack" => Self::Crash,
            "conga" => Self::Conga,
            "cowbell" => Self::Cowbell,
            "shaker" => Self::Shaker,
            _ => Self::Percussion,
        }
    }

    /// Loudness against the kick, in dB. The backbeat sits just under the
    /// kick, toms and crashes behind it, and hats, ride and small percussion
    /// well below, as on a miked kit.
    const fn below_kick_db(self) -> f32 {
        match self {
            Self::Kick => 0.0,
            Self::Snare => -3.0,
            Self::SecondSnare | Self::Tom => -5.0,
            Self::Clap => -6.0,
            Self::Crash | Self::Conga => -8.0,
            Self::Rim => -10.0,
            Self::Percussion => -11.0,
            Self::OpenHat => -12.0,
            Self::Ride | Self::Cowbell => -13.0,
            Self::ClosedHat => -14.0,
            Self::PedalHat | Self::Shaker => -17.0,
        }
    }
}

/// Measured level of one sample.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct HitLevel {
    pub role: DrumRole,
    /// [`crate::loudness::hit_loudness`].
    pub lufs: f32,
    pub peak_db: f32,
}

/// Levels by kit and voice (`factory`) or by pack and path (`content`).
#[derive(Default, Serialize, Deserialize)]
pub struct DrumLevels {
    pub factory: HashMap<String, HashMap<String, HitLevel>>,
    pub content: HashMap<String, HashMap<String, HitLevel>>,
}

static LEVELS: LazyLock<DrumLevels> = LazyLock::new(|| {
    serde_json::from_str(include_str!("drum_levels.json")).expect("drum_levels.json is valid")
});

/// The measured level of `sample`, or `None` for a file of the user's own.
pub fn sample_level(sample: &SampleRef) -> Option<HitLevel> {
    match sample {
        SampleRef::Factory { kit, voice } => LEVELS.factory.get(kit)?.get(voice).copied(),
        SampleRef::Content { pack, path } => LEVELS.content.get(pack)?.get(path).copied(),
        SampleRef::File { .. } => None,
    }
}

/// How loud a kit's kick can be. The kick and snare carry the beat, so a kit
/// whose kick or snare would clip gets quieter as a whole and keeps its balance.
fn kick_lufs(kit: impl Iterator<Item = HitLevel>) -> f32 {
    kit.filter(|level| matches!(level.role, DrumRole::Kick | DrumRole::Snare))
        .map(|level| PEAK_CEILING_DB - level.peak_db + level.lufs - level.role.below_kick_db())
        .fold(KICK_LUFS, f32::min)
}

/// The mixed gain of each pad in a bank. A pad whose sample was never
/// measured gets `None` and should keep the gain it has.
///
/// A factory voice is always mixed as part of its own kit, so replacing one
/// drum of a kit does not change where the others belong.
pub fn kit_gains(pads: &[DrumPad]) -> Vec<Option<f32>> {
    let sounds: Vec<_> = pads
        .iter()
        .map(|pad| {
            let sample = pad.sample.as_ref().filter(|_| pad.layers.is_none())?;
            Some((sample, sample_level(sample)?))
        })
        .collect();
    let content_kick = kick_lufs(
        sounds
            .iter()
            .flatten()
            .filter(|(sample, _)| matches!(sample, SampleRef::Content { .. }))
            .map(|(_, level)| *level),
    );
    sounds
        .into_iter()
        .map(|sound| {
            let (sample, level) = sound?;
            let kick = match sample {
                SampleRef::Factory { kit, .. } => kick_lufs(LEVELS.factory[kit].values().copied()),
                _ => content_kick,
            };
            let wanted = kick + level.role.below_kick_db() - level.lufs;
            let gain = 10.0_f32.powf(wanted.min(PEAK_CEILING_DB - level.peak_db) / 20.0);
            // Whole percents: what the pad's volume readout shows.
            Some((gain.min(MAX_GAIN) * 100.0).round() / 100.0)
        })
        .collect()
}

/// Set every measured pad of a freshly loaded kit to its mixed volume.
pub fn mix_kit(pads: &mut [DrumPad]) {
    let gains = kit_gains(pads);
    for (pad, gain) in pads.iter_mut().zip(gains) {
        if let Some(gain) = gain {
            pad.gain = gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drum_synth::{factory_kits, render_factory_voice};
    use crate::loudness::hit_loudness;

    fn pads(kit: &crate::drum_synth::FactoryKit) -> Vec<DrumPad> {
        kit.voices
            .iter()
            .map(|&(voice, note)| DrumPad {
                sample: Some(SampleRef::Factory {
                    kit: kit.name.into(),
                    voice: voice.into(),
                }),
                ..DrumPad::empty(note)
            })
            .collect()
    }

    /// Measures the sound itself, so a changed voice or a stale level file
    /// cannot leave a kit out of balance.
    #[test]
    fn every_factory_kit_loads_with_the_balance_of_a_miked_kit() {
        for kit in factory_kits() {
            let mut pads = pads(kit);
            mix_kit(&mut pads);
            let heard: HashMap<&str, (f32, f32)> = kit
                .voices
                .iter()
                .zip(&pads)
                .map(|(&(voice, _), pad)| {
                    let frames = render_factory_voice(kit.name, voice, 48_000).unwrap();
                    let peak = frames
                        .iter()
                        .fold(0.0_f32, |peak, f| peak.max(f.left.abs()).max(f.right.abs()));
                    let gain_db = 20.0 * pad.gain.log10();
                    (
                        voice,
                        (hit_loudness(&frames, 48_000) + gain_db, peak * pad.gain),
                    )
                })
                .collect();
            let kick = heard["Kick"].0;
            for (voice, (lufs, peak)) in &heard {
                assert!(*peak <= 0.9, "{} {voice} peaks at {peak}", kit.name);
                let wanted = DrumRole::named(voice).below_kick_db();
                // A spiky voice may stop at the peak ceiling, never above.
                let capped = *peak > 0.88;
                let off = lufs - kick - wanted;
                assert!(
                    off.abs() < 0.6 || (capped && off < 0.0),
                    "{} {voice} is {:.1} dB from the kick, wanted {wanted}",
                    kit.name,
                    lufs - kick
                );
            }
        }
    }

    #[test]
    fn a_kick_that_would_clip_lowers_the_whole_kit_and_unknown_files_keep_their_gain() {
        let content = |path: &str| SampleRef::Content {
            pack: "phazite-sounds".into(),
            path: path.into(),
        };
        let levels = &LEVELS.content["phazite-sounds"];
        let path = |role| {
            levels
                .iter()
                .filter(|(_, level)| level.role == role)
                .map(|(path, _)| path.as_str())
                .min()
                .unwrap()
        };
        let mut kit = vec![
            DrumPad {
                sample: Some(content(path(DrumRole::Kick))),
                ..DrumPad::empty(36)
            },
            DrumPad {
                sample: Some(content(path(DrumRole::Snare))),
                ..DrumPad::empty(38)
            },
            DrumPad {
                sample: Some(SampleRef::File {
                    path: "mine.wav".into(),
                }),
                gain: 0.42,
                ..DrumPad::empty(39)
            },
        ];
        mix_kit(&mut kit);
        let heard = |pad: &DrumPad| {
            let level = sample_level(pad.sample.as_ref().unwrap()).unwrap();
            let gain = 20.0 * pad.gain.log10();
            (level.lufs + gain, level.peak_db + gain)
        };
        let (kick, snare) = (heard(&kit[0]), heard(&kit[1]));
        assert!(kick.1 <= PEAK_CEILING_DB + 0.1 && snare.1 <= PEAK_CEILING_DB + 0.1);
        assert!((snare.0 - kick.0 + 3.0).abs() < 0.3, "{kick:?} {snare:?}");
        assert_eq!(kit[2].gain, 0.42);
    }
}
