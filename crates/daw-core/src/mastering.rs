// SPDX-License-Identifier: GPL-3.0-or-later
//! One-action mastering and bus recipes built only from existing native effects.
//!
//! A recipe is a fixed, validated serial chain of ordinary [`BuiltinEffect`]s
//! inserted into the existing master or track effect list. Each module remembers
//! its recipe name for display. This is independent of grouping, processing and
//! intent controls, which map onto real parameters (see [`RecipeControlDef`]).
//! Recipes never include sidechains, parallel branches, plug-ins or instruments.

use crate::device_rack::{DeviceRack, RackChain, RackDevice, RackKind, RackMacro};
use crate::midi_map::MidiTarget;
use crate::model::{
    AutomationTarget, BuiltinEffect, BuiltinEffectKind, Project, TrackKind, fresh_effect_uid,
};
use crate::params::EffectParam as P;
use crate::preset::{DevicePreset, PresetFamily, rack_preset};
use std::collections::HashSet;

/// The engine compiles at most this many built-in inserts per graph node.
pub const MAX_SERIAL_EFFECTS: usize = 8;

const EQ_LOW: u16 = 0;
const EQ_MID: u16 = 1;
const EQ_HIGH: u16 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum MasteringRecipe {
    #[serde(rename = "Clean Finish")]
    CleanFinish,
    Punch,
    Acoustic,
    #[serde(rename = "Warm Finish")]
    WarmFinish,
    #[serde(rename = "Bass Control")]
    BassControl,
    #[serde(rename = "Smooth Top")]
    SmoothTop,
    #[serde(rename = "Stereo Check")]
    StereoCheck,
    #[serde(rename = "Drum Glue")]
    DrumGlue,
    #[serde(rename = "Even Level")]
    EvenLevel,
    #[serde(rename = "Clear Centre")]
    ClearCentre,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipeDestination {
    Master,
    Bus,
}

impl RecipeDestination {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Master => "master",
            Self::Bus => "bus",
        }
    }

    pub const fn accepts(self, kind: TrackKind) -> bool {
        match self {
            Self::Master => matches!(kind, TrackKind::Master),
            Self::Bus => matches!(kind, TrackKind::Audio | TrackKind::Midi | TrackKind::Group),
        }
    }
}

/// Where an action applies. `Track(id)` is an ordinary audio, MIDI or group
/// track; the master channel is separate from the track list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecipeTarget {
    Master,
    Track(u64),
}

impl RecipeTarget {
    pub const fn is_master(self) -> bool {
        matches!(self, Self::Master)
    }

    pub const fn track_id(self) -> Option<u64> {
        match self {
            Self::Master => None,
            Self::Track(id) => Some(id),
        }
    }
}

/// One linear mapping from an intent control value onto a real effect
/// parameter inside a recipe module.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecipeMapping {
    /// Index into the recipe's module list.
    pub module: u8,
    /// Stable `EffectParam` bank index.
    pub param: u16,
    /// Target parameter value when the control is at its minimum.
    pub target_min: f32,
    /// Target parameter value when the control is at its maximum.
    pub target_max: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecipeControlDef {
    pub label: &'static str,
    /// Display unit for values in `min..=max` (for example `dB` or `ms`).
    pub unit: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub help: &'static str,
    pub mappings: &'static [RecipeMapping],
}

#[derive(Clone, Copy, Debug)]
pub struct RecipeModuleDef {
    pub kind: BuiltinEffectKind,
    /// Fixed parameter values applied before the controls.
    pub fixed: &'static [(u16, f32)],
}

#[derive(Clone, Copy, Debug)]
pub struct MasteringRecipeDef {
    pub name: &'static str,
    pub destination: RecipeDestination,
    /// What changes in one plain sentence.
    pub summary: &'static str,
    /// When this belongs on the master or a bus.
    pub when: &'static str,
    /// What to listen for and when to bypass.
    pub listen: &'static str,
    pub bypass_reason: &'static str,
    pub modules: &'static [RecipeModuleDef],
    pub controls: &'static [RecipeControlDef],
}

impl MasteringRecipe {
    /// Offered recipes in discovery order: the first master trial set, then
    /// the remaining master chains and the bus chains.
    pub const ALL: [Self; 10] = [
        Self::CleanFinish,
        Self::Punch,
        Self::Acoustic,
        Self::WarmFinish,
        Self::BassControl,
        Self::SmoothTop,
        Self::StereoCheck,
        Self::DrumGlue,
        Self::EvenLevel,
        Self::ClearCentre,
    ];

    pub const MASTER: [Self; 7] = [
        Self::CleanFinish,
        Self::Punch,
        Self::Acoustic,
        Self::WarmFinish,
        Self::BassControl,
        Self::SmoothTop,
        Self::StereoCheck,
    ];

    pub const BUS: [Self; 3] = [Self::DrumGlue, Self::EvenLevel, Self::ClearCentre];

    /// Recipes held back until their safety criteria are genuinely met.
    pub const WITHHELD: [(&'static str, &'static str); 1] = [(
        "Peak Guard",
        "true-peak limiting and a dbtp ceiling are not qualified; only sample-peak dBFS limiting is available",
    )];

    pub fn def(self) -> &'static MasteringRecipeDef {
        match self {
            Self::CleanFinish => &CLEAN_FINISH,
            Self::Punch => &PUNCH,
            Self::Acoustic => &ACOUSTIC,
            Self::WarmFinish => &WARM_FINISH,
            Self::BassControl => &BASS_CONTROL,
            Self::SmoothTop => &SMOOTH_TOP,
            Self::StereoCheck => &STEREO_CHECK,
            Self::DrumGlue => &DRUM_GLUE,
            Self::EvenLevel => &EVEN_LEVEL,
            Self::ClearCentre => &CLEAR_CENTRE,
        }
    }

    pub fn destination(self) -> RecipeDestination {
        self.def().destination
    }

    pub fn has_limiter(self) -> bool {
        self.def()
            .modules
            .iter()
            .any(|module| module.kind == BuiltinEffectKind::Limiter)
    }

    pub fn accepts_target(self, target: RecipeTarget) -> bool {
        matches!(
            (self.destination(), target),
            (RecipeDestination::Master, RecipeTarget::Master)
                | (RecipeDestination::Bus, RecipeTarget::Track(_))
        )
    }
}

const CLEAN_FINISH: MasteringRecipeDef = MasteringRecipeDef {
    name: "Clean Finish",
    destination: RecipeDestination::Master,
    summary: "a broad eq, light bus compression and a sample-peak limiter for a controlled finish.",
    when: "a balanced mix that only needs gentle shaping, a little glue and peak control.",
    listen: "listen for softened kick attacks and dull cymbals; lower Glue or bypass if transients lose life.",
    bypass_reason: "bypass if the mix already sounds open or peaks below your ceiling.",
    modules: &[
        RecipeModuleDef {
            kind: BuiltinEffectKind::Eq3,
            fixed: &[],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Compressor,
            fixed: &[
                (P::Threshold as u16, -22.0),
                (P::Attack as u16, 25.0),
                (P::Release as u16, 250.0),
                (P::Makeup as u16, 0.0),
            ],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Limiter,
            fixed: &[(P::Release as u16, 100.0)],
        },
    ],
    controls: &[
        RecipeControlDef {
            label: "Tone",
            unit: "dB",
            min: -3.0,
            max: 3.0,
            default: 0.0,
            help: "tilt the top and bottom: positive is brighter, negative warmer. 0 leaves the eq flat.",
            mappings: &[
                RecipeMapping {
                    module: 0,
                    param: EQ_LOW,
                    target_min: 1.5,
                    target_max: -1.5,
                },
                RecipeMapping {
                    module: 0,
                    param: EQ_HIGH,
                    target_min: -3.0,
                    target_max: 3.0,
                },
            ],
        },
        RecipeControlDef {
            label: "Glue",
            unit: "%",
            min: 0.0,
            max: 100.0,
            default: 30.0,
            help: "light bus compression amount from 1:1 to 4:1. 0 is neutral.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::Ratio as u16,
                target_min: 1.0,
                target_max: 4.0,
            }],
        },
        RecipeControlDef {
            label: "Drive",
            unit: "dB",
            min: 0.0,
            max: 12.0,
            default: 1.5,
            help: "push the mix into the limiter without moving its ceiling.",
            mappings: &[RecipeMapping {
                module: 2,
                param: P::LimiterGain as u16,
                target_min: 0.0,
                target_max: 12.0,
            }],
        },
        RecipeControlDef {
            label: "Ceiling",
            unit: "dBFS",
            min: -6.0,
            max: -1.0,
            default: -1.0,
            help: "sample-peak ceiling before the master fader. this is not a dbtp guarantee; check the bounced file.",
            mappings: &[RecipeMapping {
                module: 2,
                param: P::Ceiling as u16,
                target_min: -6.0,
                target_max: -1.0,
            }],
        },
    ],
};

const PUNCH: MasteringRecipeDef = MasteringRecipeDef {
    name: "Punch",
    destination: RecipeDestination::Master,
    summary: "a slower-attack bus compressor into a sample-peak limiter for more front-of-hit punch.",
    when: "a dense mix whose first hits feel soft or buried.",
    listen: "listen for the first drum hit and the groove between hits; bypass if the low end pumps.",
    bypass_reason: "bypass if recovery cannot keep up or the groove starts pumping.",
    modules: &[
        RecipeModuleDef {
            kind: BuiltinEffectKind::Glue,
            fixed: &[
                (P::Threshold as u16, -18.0),
                (P::Ratio as u16, 2.0),
                (P::Makeup as u16, 0.0),
                (P::GlueRange as u16, 12.0),
            ],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Limiter,
            fixed: &[(P::LimiterGain as u16, 0.0), (P::Release as u16, 80.0)],
        },
    ],
    controls: &[
        RecipeControlDef {
            label: "Punch",
            unit: "ms",
            min: 0.5,
            max: 30.0,
            default: 12.0,
            help: "compressor attack: longer lets the first hit through before clamping down.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::Attack as u16,
                target_min: 0.5,
                target_max: 30.0,
            }],
        },
        RecipeControlDef {
            label: "Recovery",
            unit: "ms",
            min: 50.0,
            max: 800.0,
            default: 200.0,
            help: "how quickly the bus compressor lets go after a hit.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::Release as u16,
                target_min: 50.0,
                target_max: 800.0,
            }],
        },
        RecipeControlDef {
            label: "Glue",
            unit: "%",
            min: 0.0,
            max: 100.0,
            default: 45.0,
            help: "blend between the dry mix and parallel bus compression. 0 is neutral.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::Wet as u16,
                target_min: 0.0,
                target_max: 1.0,
            }],
        },
        RecipeControlDef {
            label: "Ceiling",
            unit: "dBFS",
            min: -6.0,
            max: -1.0,
            default: -1.0,
            help: "sample-peak ceiling before the master fader. check the bounced file rather than treating it as dbtp.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::Ceiling as u16,
                target_min: -6.0,
                target_max: -1.0,
            }],
        },
    ],
};

const ACOUSTIC: MasteringRecipeDef = MasteringRecipeDef {
    name: "Acoustic",
    destination: RecipeDestination::Master,
    summary: "broad body and air eq with optional low-ratio compression and occasional peak control.",
    when: "acoustic songs and singer-songwriter mixes that need gentle shaping without squash.",
    listen: "listen for room tails and quiet passages; bypass if compression flattens dynamics or thins the body.",
    bypass_reason: "bypass if quiet passages or room tails become uneven.",
    modules: &[
        RecipeModuleDef {
            kind: BuiltinEffectKind::Eq3,
            fixed: &[],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Compressor,
            fixed: &[
                (P::Threshold as u16, -20.0),
                (P::Attack as u16, 20.0),
                (P::Release as u16, 180.0),
                (P::Makeup as u16, 0.0),
            ],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Limiter,
            fixed: &[(P::LimiterGain as u16, 0.0), (P::Release as u16, 100.0)],
        },
    ],
    controls: &[
        RecipeControlDef {
            label: "Body",
            unit: "dB",
            min: -2.0,
            max: 2.0,
            default: 0.0,
            help: "low-band eq around the body of the instruments. 0 is flat.",
            mappings: &[RecipeMapping {
                module: 0,
                param: EQ_LOW,
                target_min: -2.0,
                target_max: 2.0,
            }],
        },
        RecipeControlDef {
            label: "Air",
            unit: "dB",
            min: -2.0,
            max: 2.0,
            default: 0.0,
            help: "high-band eq for air and string detail. 0 is flat.",
            mappings: &[RecipeMapping {
                module: 0,
                param: EQ_HIGH,
                target_min: -2.0,
                target_max: 2.0,
            }],
        },
        RecipeControlDef {
            label: "Restraint",
            unit: "%",
            min: 0.0,
            max: 100.0,
            default: 25.0,
            help: "low-ratio compression from 1:1 to 3:1. 0 is neutral.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::Ratio as u16,
                target_min: 1.0,
                target_max: 3.0,
            }],
        },
        RecipeControlDef {
            label: "Ceiling",
            unit: "dBFS",
            min: -6.0,
            max: -1.0,
            default: -1.0,
            help: "occasional sample-peak limiting before the master fader. not a dbtp guarantee.",
            mappings: &[RecipeMapping {
                module: 2,
                param: P::Ceiling as u16,
                target_min: -6.0,
                target_max: -1.0,
            }],
        },
    ],
};

const WARM_FINISH: MasteringRecipeDef = MasteringRecipeDef {
    name: "Warm Finish",
    destination: RecipeDestination::Master,
    summary: "a gentle low tilt, optional low-drive saturation and a sample-peak limiter.",
    when: "a balanced mix that feels thin or bright and needs warmth without smothering detail.",
    listen: "listen for bass definition and cymbal grit; disable saturation if it aliases or blurs transients.",
    bypass_reason: "bypass if saturation adds harsh grit or aliases on bright material.",
    modules: &[
        RecipeModuleDef {
            kind: BuiltinEffectKind::Eq3,
            fixed: &[],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Saturator,
            fixed: &[
                (P::Wet as u16, 1.0),
                (P::SatCurve as u16, 0.0),
                (P::SatOutput as u16, -1.5),
            ],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Limiter,
            fixed: &[(P::LimiterGain as u16, 0.0), (P::Release as u16, 100.0)],
        },
    ],
    controls: &[
        RecipeControlDef {
            label: "Warmth",
            unit: "dB",
            min: 0.0,
            max: 3.0,
            default: 1.0,
            help: "low tilt around the lows with a gentle top cut. 0 is flat.",
            mappings: &[
                RecipeMapping {
                    module: 0,
                    param: EQ_LOW,
                    target_min: 0.0,
                    target_max: 3.0,
                },
                RecipeMapping {
                    module: 0,
                    param: EQ_HIGH,
                    target_min: 0.0,
                    target_max: -1.5,
                },
            ],
        },
        RecipeControlDef {
            label: "Colour",
            unit: "dB",
            min: -4.0,
            max: 4.0,
            default: 0.0,
            help: "tone tilt after saturation: darker or brighter. 0 is neutral.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::SatTone as u16,
                target_min: -4.0,
                target_max: 4.0,
            }],
        },
        RecipeControlDef {
            label: "Drive",
            unit: "dB",
            min: 0.0,
            max: 12.0,
            default: 2.0,
            help: "how hard the mix hits the soft saturation curve. lower if it sounds gritty.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::SatDrive as u16,
                target_min: 0.0,
                target_max: 12.0,
            }],
        },
        RecipeControlDef {
            label: "Ceiling",
            unit: "dBFS",
            min: -6.0,
            max: -1.0,
            default: -1.0,
            help: "sample-peak ceiling before the master fader. not a dbtp guarantee.",
            mappings: &[RecipeMapping {
                module: 2,
                param: P::Ceiling as u16,
                target_min: -6.0,
                target_max: -1.0,
            }],
        },
    ],
};

const BASS_CONTROL: MasteringRecipeDef = MasteringRecipeDef {
    name: "Bass Control",
    destination: RecipeDestination::Master,
    summary: "fixed-split low-band dynamics with a limiter; crossover splits stay fixed at 200 Hz and 2.5 kHz.",
    when: "a mix whose low end occasionally jumps above the rest of the arrangement.",
    listen: "check bass notes for pumping and vocal movement; bypass if the low end feels squashed.",
    bypass_reason: "bypass if low notes pump or the static split does not suit the song.",
    modules: &[
        RecipeModuleDef {
            kind: BuiltinEffectKind::Multiband,
            fixed: &[
                (P::MbCross1 as u16, 200.0),
                (P::MbCross2 as u16, 2500.0),
                (P::Attack as u16, 20.0),
                (P::MbLowAbove as u16, -22.0),
                (P::MbLowBelow as u16, -80.0),
                (P::MbLowBelowRatio as u16, 1.0),
                (P::MbLowGain as u16, 0.0),
                // Mid and high bands stay neutral; their above thresholds sit at 0 dB.
                (P::MbMidAbove as u16, 0.0),
                (P::MbMidAboveRatio as u16, 1.0),
                (P::MbMidBelow as u16, -80.0),
                (P::MbMidBelowRatio as u16, 1.0),
                (P::MbMidGain as u16, 0.0),
                (P::MbHighAbove as u16, 0.0),
                (P::MbHighAboveRatio as u16, 1.0),
                (P::MbHighBelow as u16, -80.0),
                (P::MbHighBelowRatio as u16, 1.0),
                (P::MbHighGain as u16, 0.0),
                (P::MbOutput as u16, 0.0),
            ],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Limiter,
            fixed: &[(P::Release as u16, 80.0)],
        },
    ],
    controls: &[
        RecipeControlDef {
            label: "Bass restraint",
            unit: "%",
            min: 0.0,
            max: 100.0,
            default: 30.0,
            help: "low-band compression ratio from 1:1 to 4:1 above a fixed -22 dB threshold. 0 is neutral.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::MbLowAboveRatio as u16,
                target_min: 1.0,
                target_max: 4.0,
            }],
        },
        RecipeControlDef {
            label: "Release",
            unit: "ms",
            min: 50.0,
            max: 800.0,
            default: 180.0,
            help: "how quickly the low band recovers after a peak.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::Release as u16,
                target_min: 50.0,
                target_max: 800.0,
            }],
        },
        RecipeControlDef {
            label: "Drive",
            unit: "dB",
            min: 0.0,
            max: 12.0,
            default: 1.5,
            help: "push the mix into the limiter without moving its ceiling.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::LimiterGain as u16,
                target_min: 0.0,
                target_max: 12.0,
            }],
        },
        RecipeControlDef {
            label: "Ceiling",
            unit: "dBFS",
            min: -6.0,
            max: -1.0,
            default: -1.0,
            help: "sample-peak ceiling before the master fader. not a dbtp guarantee.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::Ceiling as u16,
                target_min: -6.0,
                target_max: -1.0,
            }],
        },
    ],
};

const SMOOTH_TOP: MasteringRecipeDef = MasteringRecipeDef {
    name: "Smooth Top",
    destination: RecipeDestination::Master,
    summary: "a high-band de-esser for excess top-end peaks into a sample-peak limiter.",
    when: "a mix with occasional harsh top-end peaks on cymbals or vocals.",
    listen: "check vocal consonants and cymbal decay; prefer a track fix for isolated sibilance.",
    bypass_reason: "bypass if the top end sounds dull or isolated sibilance belongs on one track.",
    modules: &[
        RecipeModuleDef {
            kind: BuiltinEffectKind::DeEss,
            fixed: &[(P::Threshold as u16, -28.0), (P::KeyListen as u16, 0.0)],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Limiter,
            fixed: &[(P::Release as u16, 80.0)],
        },
    ],
    controls: &[
        RecipeControlDef {
            label: "Focus",
            unit: "Hz",
            min: 4000.0,
            max: 12000.0,
            default: 6500.0,
            help: "the high-band split where excess peaks are caught.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::DeEssFreq as u16,
                target_min: 4000.0,
                target_max: 12000.0,
            }],
        },
        RecipeControlDef {
            label: "Softness",
            unit: "dB",
            min: 0.0,
            max: 6.0,
            default: 2.5,
            help: "deepest top-band reduction above the fixed -28 dB threshold. 0 is neutral.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::DeEssRange as u16,
                target_min: 0.0,
                target_max: 6.0,
            }],
        },
        RecipeControlDef {
            label: "Drive",
            unit: "dB",
            min: 0.0,
            max: 12.0,
            default: 1.0,
            help: "push the mix into the limiter without moving its ceiling.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::LimiterGain as u16,
                target_min: 0.0,
                target_max: 12.0,
            }],
        },
        RecipeControlDef {
            label: "Ceiling",
            unit: "dBFS",
            min: -6.0,
            max: -1.0,
            default: -1.0,
            help: "sample-peak ceiling before the master fader. not a dbtp guarantee.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::Ceiling as u16,
                target_min: -6.0,
                target_max: -1.0,
            }],
        },
    ],
};

const STEREO_CHECK: MasteringRecipeDef = MasteringRecipeDef {
    name: "Stereo Check",
    destination: RecipeDestination::Master,
    summary: "a stereo utility to narrow or widen, centre the bass and trim output; start unchanged.",
    when: "checking width, bass centring and mono compatibility before committing a mix.",
    listen: "listen in mono with the audition Mono button; bypass if the mix thins or loses its centre.",
    bypass_reason: "bypass if mono loses weight or width changes weaken the centre.",
    modules: &[RecipeModuleDef {
        kind: BuiltinEffectKind::Utility,
        fixed: &[],
    }],
    controls: &[
        RecipeControlDef {
            label: "Width",
            unit: "%",
            min: 0.0,
            max: 200.0,
            default: 100.0,
            help: "stereo width from mono sum at 0 to double at 200. 100 is unchanged.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::UtilityWidth as u16,
                target_min: 0.0,
                target_max: 2.0,
            }],
        },
        RecipeControlDef {
            label: "Bass mono",
            unit: "Hz",
            min: 0.0,
            max: 500.0,
            default: 0.0,
            help: "fold frequencies below this point to mono. 0 is off.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::UtilityBassMono as u16,
                target_min: 0.0,
                target_max: 500.0,
            }],
        },
        RecipeControlDef {
            label: "Output",
            unit: "dB",
            min: -12.0,
            max: 6.0,
            default: 0.0,
            help: "output trim after the stereo utility. 0 is unity.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::UtilityGain as u16,
                target_min: -12.0,
                target_max: 6.0,
            }],
        },
    ],
};

const DRUM_GLUE: MasteringRecipeDef = MasteringRecipeDef {
    name: "Drum Glue",
    destination: RecipeDestination::Bus,
    summary: "album-style bus compression with parallel blend and makeup trim on a drum bus.",
    when: "a drum bus whose hits feel separate and need one shared envelope.",
    listen: "check snare attack and phase alignment; bypass if the kit pumps or loses punch.",
    bypass_reason: "bypass if attack or recovery pumps the kit or smears transients.",
    modules: &[RecipeModuleDef {
        kind: BuiltinEffectKind::Glue,
        fixed: &[
            (P::Threshold as u16, -16.0),
            (P::Ratio as u16, 2.0),
            (P::GlueRange as u16, 12.0),
        ],
    }],
    controls: &[
        RecipeControlDef {
            label: "Attack",
            unit: "ms",
            min: 0.5,
            max: 30.0,
            default: 8.0,
            help: "how fast the bus clamps: longer keeps the attack transient.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::Attack as u16,
                target_min: 0.5,
                target_max: 30.0,
            }],
        },
        RecipeControlDef {
            label: "Recovery",
            unit: "ms",
            min: 50.0,
            max: 800.0,
            default: 180.0,
            help: "how quickly the bus lets go after a hit.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::Release as u16,
                target_min: 50.0,
                target_max: 800.0,
            }],
        },
        RecipeControlDef {
            label: "Blend",
            unit: "%",
            min: 0.0,
            max: 100.0,
            default: 60.0,
            help: "parallel blend between dry drums and compressed drums. 0 is neutral.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::Wet as u16,
                target_min: 0.0,
                target_max: 1.0,
            }],
        },
        RecipeControlDef {
            label: "Trim",
            unit: "dB",
            min: 0.0,
            max: 12.0,
            default: 0.0,
            help: "makeup gain after compression. 0 is neutral.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::Makeup as u16,
                target_min: 0.0,
                target_max: 12.0,
            }],
        },
    ],
};

const EVEN_LEVEL: MasteringRecipeDef = MasteringRecipeDef {
    name: "Even Level",
    destination: RecipeDestination::Bus,
    summary: "compression with optional vocal de-essing and an output trim on a bass or vocal channel.",
    when: "a bass or vocal track that jumps in level and needs gentle control.",
    listen: "check breaths and pitch definition; keep Sibilance at 0 for bass and bypass if it flattens performance.",
    bypass_reason: "bypass if breaths or low notes feel clamped or the performance loses life.",
    modules: &[
        RecipeModuleDef {
            kind: BuiltinEffectKind::Compressor,
            fixed: &[
                (P::Ratio as u16, 2.0),
                (P::Attack as u16, 15.0),
                (P::Makeup as u16, 0.0),
            ],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::DeEss,
            fixed: &[
                (P::DeEssFreq as u16, 6500.0),
                (P::Threshold as u16, -30.0),
                (P::KeyListen as u16, 0.0),
            ],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Utility,
            fixed: &[],
        },
    ],
    controls: &[
        RecipeControlDef {
            label: "Threshold",
            unit: "dB",
            min: -40.0,
            max: -6.0,
            default: -18.0,
            help: "level where 2:1 compression starts.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::Threshold as u16,
                target_min: -40.0,
                target_max: -6.0,
            }],
        },
        RecipeControlDef {
            label: "Recovery",
            unit: "ms",
            min: 30.0,
            max: 800.0,
            default: 150.0,
            help: "how quickly compression releases.",
            mappings: &[RecipeMapping {
                module: 0,
                param: P::Release as u16,
                target_min: 30.0,
                target_max: 800.0,
            }],
        },
        RecipeControlDef {
            label: "Sibilance",
            unit: "dB",
            min: 0.0,
            max: 6.0,
            default: 0.0,
            help: "top-band reduction for vocals only. 0 is neutral for bass and instruments.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::DeEssRange as u16,
                target_min: 0.0,
                target_max: 6.0,
            }],
        },
        RecipeControlDef {
            label: "Trim",
            unit: "dB",
            min: -12.0,
            max: 12.0,
            default: 0.0,
            help: "makeup or cut after the compressor and de-esser. 0 is unity.",
            mappings: &[RecipeMapping {
                module: 2,
                param: P::UtilityGain as u16,
                target_min: -12.0,
                target_max: 12.0,
            }],
        },
    ],
};

const CLEAR_CENTRE: MasteringRecipeDef = MasteringRecipeDef {
    name: "Clear Centre",
    destination: RecipeDestination::Bus,
    summary: "a broad low-mid cut and stereo utility for a music bus, with a mono check warning.",
    when: "a busy music bus whose low mids build up around the centre.",
    listen: "listen in mono; bypass if the mix thins or width changes weaken the centre.",
    bypass_reason: "bypass if the mix loses body or mono playback loses the centre.",
    modules: &[
        RecipeModuleDef {
            kind: BuiltinEffectKind::Eq3,
            fixed: &[],
        },
        RecipeModuleDef {
            kind: BuiltinEffectKind::Utility,
            fixed: &[],
        },
    ],
    controls: &[
        RecipeControlDef {
            label: "Body",
            unit: "dB",
            min: 0.0,
            max: 6.0,
            default: 1.5,
            help: "low-mid cut around the body. the amount is positive reduction; 0 is neutral.",
            mappings: &[RecipeMapping {
                module: 0,
                param: EQ_MID,
                target_min: 0.0,
                target_max: -6.0,
            }],
        },
        RecipeControlDef {
            label: "Width",
            unit: "%",
            min: 50.0,
            max: 200.0,
            default: 100.0,
            help: "stereo width: below 100 narrows the bus, above widens it. 100 is unchanged.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::UtilityWidth as u16,
                target_min: 0.5,
                target_max: 2.0,
            }],
        },
        RecipeControlDef {
            label: "Trim",
            unit: "dB",
            min: -6.0,
            max: 6.0,
            default: 0.0,
            help: "output trim after the bus chain. 0 is unity.",
            mappings: &[RecipeMapping {
                module: 1,
                param: P::UtilityGain as u16,
                target_min: -6.0,
                target_max: 6.0,
            }],
        },
    ],
};

fn unique_uid(used: &mut HashSet<u64>) -> u64 {
    loop {
        let uid = fresh_effect_uid();
        if uid != 0 && used.insert(uid) {
            return uid;
        }
    }
}

fn module_for(recipe: MasteringRecipe, index: u8) -> Option<&'static RecipeModuleDef> {
    recipe.def().modules.get(usize::from(index))
}

/// All project device IDs that a new effect must not collide with.
fn used_device_uids(project: &Project) -> HashSet<u64> {
    let mut used = HashSet::new();
    used.extend(project.master.effects.iter().map(|effect| effect.uid));
    let target_uid = |target: AutomationTarget| match target {
        AutomationTarget::DeviceParam { device_uid, .. }
        | AutomationTarget::MasterDevice { device_uid, .. } => Some(device_uid),
        AutomationTarget::PluginParam { insert_uid, .. } => Some(insert_uid),
        _ => None,
    };
    used.extend(
        project
            .master
            .automation
            .iter()
            .filter_map(|lane| target_uid(lane.target)),
    );
    used.extend(
        project
            .midi_mappings
            .iter()
            .filter_map(|mapping| match mapping.target {
                MidiTarget::Param(target) => target_uid(target),
                MidiTarget::Transport(_) => None,
            }),
    );
    for track in &project.tracks {
        used.extend(track.native_device_uids());
        used.extend(track.live_inserts.iter().map(|insert| insert.uid));
        used.extend(
            track
                .automation
                .iter()
                .filter_map(|lane| target_uid(lane.target)),
        );
        used.extend(
            track
                .all_clips()
                .chain(track.take_lanes.iter().map(|lane| &lane.take))
                .flat_map(|clip| clip.envelopes.iter())
                .filter_map(|envelope| target_uid(envelope.lane.target)),
        );
        if let Some(chain) = &track.device_chain {
            used.extend(chain.instrument);
            used.extend(chain.instrument_rack);
            used.extend(chain.effects.iter().map(|entry| match entry {
                crate::model::TrackEffectRef::Builtin(uid)
                | crate::model::TrackEffectRef::Plugin(uid)
                | crate::model::TrackEffectRef::Rack(uid) => *uid,
            }));
        }
        used.extend(track.racks.iter().flat_map(|rack| {
            let mut ids = Vec::new();
            rack.visit_ids(&mut |uid| ids.push(uid));
            ids
        }));
    }
    used
}

// Device references and automation use IDs, so a zero or shared limiter ID
// cannot be removed safely without also changing the meaning of those references.
fn validate_limiter_replacement(
    project: &Project,
    effects: &[BuiltinEffect],
) -> Result<(), String> {
    let mut counts = std::collections::HashMap::<u64, usize>::new();
    let mut count = |uid| *counts.entry(uid).or_default() += 1;
    for effect in &project.master.effects {
        count(effect.uid);
    }
    for track in &project.tracks {
        for uid in track.native_device_uids() {
            count(uid);
        }
        for insert in &track.live_inserts {
            count(insert.uid);
        }
        for rack in &track.racks {
            rack.visit_ids(&mut count);
        }
    }
    for effect in effects
        .iter()
        .filter(|effect| effect.kind == BuiltinEffectKind::Limiter)
    {
        if effect.uid == 0 || counts.get(&effect.uid).copied() != Some(1) {
            return Err("cannot replace a limiter with a missing or duplicate device ID; repair device identities first".into());
        }
    }
    Ok(())
}

/// Build fresh editable effects for a recipe, in signal order, with its
/// conservative defaults applied. Every returned ID is newly allocated.
pub fn recipe_effects(recipe: MasteringRecipe) -> Vec<BuiltinEffect> {
    let mut used = HashSet::new();
    build_recipe_effects(recipe, &mut used)
}

fn build_recipe_effects(recipe: MasteringRecipe, used: &mut HashSet<u64>) -> Vec<BuiltinEffect> {
    let def = recipe.def();
    let mut effects = Vec::with_capacity(def.modules.len());
    for module in def.modules {
        let mut effect = BuiltinEffect::new(module.kind);
        effect.mastering_recipe = Some(recipe);
        effect.uid = unique_uid(used);
        for &(param, value) in module.fixed {
            let applied = effect.set_param_value(param, value);
            debug_assert!(
                applied,
                "{} fixed param {param} is not on {:?}",
                def.name, module.kind
            );
        }
        effects.push(effect);
    }
    for (control, def) in def.controls.iter().enumerate() {
        apply_recipe_control(&mut effects, recipe, control, def.default);
    }
    effects
}

/// Write one intent control value onto its real effect parameters. Returns
/// true when at least one parameter changed. Values are clamped to the
/// control's declared range; non-finite values snap back to the default.
pub fn apply_recipe_control(
    effects: &mut [BuiltinEffect],
    recipe: MasteringRecipe,
    control: usize,
    value: f32,
) -> bool {
    let Some(def) = recipe.def().controls.get(control) else {
        return false;
    };
    let value = if value.is_finite() {
        value.clamp(def.min, def.max)
    } else {
        def.default
    };
    let span = def.max - def.min;
    let t = if span > 0.0 {
        (value - def.min) / span
    } else {
        0.0
    };
    let mut changed = false;
    for mapping in def.mappings {
        let Some(module) = module_for(recipe, mapping.module) else {
            continue;
        };
        let Some(effect) = effects.get_mut(usize::from(mapping.module)) else {
            continue;
        };
        if effect.kind != module.kind {
            continue;
        }
        let target = mapping.target_min + t * (mapping.target_max - mapping.target_min);
        if effect.set_param_value(mapping.param, target) {
            changed = true;
        }
    }
    changed
}

/// Read an intent control back from its first mapped real parameter. Used by
/// the active-session control surface; returns `None` when the mapped module
/// was removed or replaced.
pub fn read_recipe_control(
    effects: &[BuiltinEffect],
    recipe: MasteringRecipe,
    control: usize,
) -> Option<f32> {
    let def = recipe.def().controls.get(control)?;
    let mapping = def.mappings.first()?;
    let module = module_for(recipe, mapping.module)?;
    let effect = effects.get(usize::from(mapping.module))?;
    if effect.kind != module.kind {
        return None;
    }
    let current = effect.param_values()[usize::from(mapping.param)];
    let target_span = mapping.target_max - mapping.target_min;
    let t = if target_span.abs() > f32::EPSILON {
        ((current - mapping.target_min) / target_span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Some(def.min + t * (def.max - def.min))
}

/// Preview of one recipe application: destination, order before and after,
/// limiter conflicts and the automation/mappings that target a replaced
/// limiter. Nothing in the project changes while planning.
#[derive(Clone, Debug, PartialEq)]
pub struct RecipePlan {
    pub recipe: MasteringRecipe,
    pub target: RecipeTarget,
    pub destination: RecipeDestination,
    pub existing: Vec<(u64, BuiltinEffectKind)>,
    pub kept: Vec<BuiltinEffectKind>,
    pub removed: Vec<BuiltinEffectKind>,
    pub added: Vec<BuiltinEffectKind>,
    pub final_order: Vec<BuiltinEffectKind>,
    /// True when the recipe has a limiter and the destination already has one.
    pub duplicate_limiter: bool,
    pub replace_limiters: bool,
    /// Automation lanes targeting a limiter that would be removed.
    pub affected_automation_lanes: usize,
    /// Project MIDI mappings targeting a limiter that would be removed.
    pub affected_midi_mappings: usize,
    pub(crate) removed_uids: Vec<u64>,
}

/// Human-readable destination line for previews.
pub fn destination_label(project: &Project, target: RecipeTarget) -> String {
    match target {
        RecipeTarget::Master => "Master inserts (before the master fader)".into(),
        RecipeTarget::Track(id) => project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .map(|track| match track.kind {
                TrackKind::Group => format!("Bus '{}' inserts", track.name),
                TrackKind::Return => format!("Return '{}' inserts", track.name),
                TrackKind::Audio => format!("Audio track '{}' inserts", track.name),
                TrackKind::Midi => format!("MIDI track '{}' inserts", track.name),
                TrackKind::Master => "Master inserts".into(),
            })
            .unwrap_or_else(|| "selected track inserts".into()),
    }
}

fn target_kind(project: &Project, target: RecipeTarget) -> Result<Option<TrackKind>, String> {
    match target {
        RecipeTarget::Master => Ok(Some(TrackKind::Master)),
        RecipeTarget::Track(id) => project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .map(|track| Some(track.kind))
            .ok_or_else(|| "the selected track is unavailable".into()),
    }
}

fn target_effects(project: &Project, target: RecipeTarget) -> Result<Vec<BuiltinEffect>, String> {
    if let RecipeTarget::Track(id) = target {
        let track = project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .ok_or("the selected track is unavailable")?;
        if track.frozen.is_some() {
            return Err("unfreeze the track before changing its devices".into());
        }
        return Ok(track.effects.clone());
    }
    Ok(project.master.effects.clone())
}

fn limiter_conflicts(
    project: &Project,
    target: RecipeTarget,
    removed: &HashSet<u64>,
) -> (usize, usize) {
    if removed.is_empty() {
        return (0, 0);
    }
    let (lanes, mappings) = match target {
        RecipeTarget::Master => {
            let lanes = project
                .master
                .automation
                .iter()
                .filter(|lane| lane_targets_removed(lane.target, removed))
                .count()
                + project.tracks.iter().flat_map(|track| {
                    track.all_clips().chain(track.take_lanes.iter().map(|lane| &lane.take))
                }).flat_map(|clip| &clip.envelopes)
                    .filter(|envelope| matches!(envelope.lane.target,
                        AutomationTarget::MasterDevice { device_uid, .. } if removed.contains(&device_uid)))
                    .count();
            let mappings = project
                .midi_mappings
                .iter()
                .filter(|mapping| mapping_targets_removed(mapping.target, removed))
                .count();
            (lanes, mappings)
        }
        RecipeTarget::Track(id) => {
            let Some(track) = project.tracks.iter().find(|track| track.id == id) else {
                return (0, 0);
            };
            let lanes = track
                .automation
                .iter()
                .chain(
                    track
                        .all_clips()
                        .chain(track.take_lanes.iter().map(|lane| &lane.take))
                        .flat_map(|clip| clip.envelopes.iter().map(|envelope| &envelope.lane)),
                )
                .filter(|lane| lane_targets_removed(lane.target, removed))
                .count();
            let mappings = project
                .midi_mappings
                .iter()
                .filter(|mapping| mapping_targets_removed(mapping.target, removed))
                .count();
            (lanes, mappings)
        }
    };
    (lanes, mappings)
}

fn lane_targets_removed(target: AutomationTarget, removed: &HashSet<u64>) -> bool {
    match target {
        AutomationTarget::MasterDevice { device_uid, .. }
        | AutomationTarget::DeviceParam { device_uid, .. } => removed.contains(&device_uid),
        _ => false,
    }
}

fn mapping_targets_removed(target: MidiTarget, removed: &HashSet<u64>) -> bool {
    match target {
        MidiTarget::Param(inner) => lane_targets_removed(inner, removed),
        MidiTarget::Transport(_) => false,
    }
}

/// Plan a recipe application without changing the project. Destination,
/// frozen state, compatibility and the eight-insert engine limit are checked
/// before any mutation can occur.
pub fn plan_recipe(
    project: &Project,
    target: RecipeTarget,
    recipe: MasteringRecipe,
    replace_limiters: bool,
) -> Result<RecipePlan, String> {
    let def = recipe.def();
    let kind = target_kind(project, target)?;
    let Some(kind) = kind else {
        return Err("no destination".into());
    };
    if !def.destination.accepts(kind) {
        return Err(match def.destination {
            RecipeDestination::Master => {
                format!(
                    "{} belongs on the master channel; select MASTER first",
                    def.name
                )
            }
            RecipeDestination::Bus => {
                format!("{} belongs on an audio, MIDI or group bus track", def.name)
            }
        });
    }
    if let RecipeTarget::Track(id) = target {
        if matches!(kind, TrackKind::Return) {
            return Err("bus chains belong on audio, midi or group tracks".into());
        }
        let _ = id;
    }
    let existing = target_effects(project, target)?;
    let has_limiter = recipe.has_limiter();
    let mut removed_uids = Vec::new();
    if has_limiter && replace_limiters {
        validate_limiter_replacement(project, &existing)?;
        removed_uids.extend(
            existing
                .iter()
                .filter(|effect| effect.kind == BuiltinEffectKind::Limiter)
                .map(|effect| effect.uid),
        );
    }
    let removed_set: HashSet<u64> = removed_uids.iter().copied().collect();
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    for effect in &existing {
        if removed_set.contains(&effect.uid) {
            removed.push(effect.kind);
        } else {
            kept.push(effect.kind);
        }
    }
    let added: Vec<BuiltinEffectKind> = def.modules.iter().map(|module| module.kind).collect();
    let final_len = kept.len() + added.len();
    if final_len > MAX_SERIAL_EFFECTS {
        return Err(format!(
            "that would make {final_len} devices; this chain fits at most {MAX_SERIAL_EFFECTS}. remove or bypass some first."
        ));
    }
    let duplicate_limiter = has_limiter
        && existing
            .iter()
            .any(|effect| effect.kind == BuiltinEffectKind::Limiter);
    let (affected_automation_lanes, affected_midi_mappings) =
        limiter_conflicts(project, target, &removed_set);
    let final_order = kept.iter().chain(added.iter()).copied().collect();
    Ok(RecipePlan {
        recipe,
        target,
        destination: def.destination,
        existing: existing
            .iter()
            .map(|effect| (effect.uid, effect.kind))
            .collect(),
        kept,
        removed,
        added,
        final_order,
        duplicate_limiter,
        replace_limiters: has_limiter && replace_limiters,
        affected_automation_lanes,
        affected_midi_mappings,
        removed_uids,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppliedRecipe {
    pub plan: RecipePlan,
    pub module_ids: Vec<u64>,
}

/// Apply one recipe as a single project edit. All compatibility, limiter and
/// capacity checks run first; on error the project is untouched. Existing
/// automation lanes and MIDI mappings are never deleted (orbited lanes stay
/// dormant and resume if undo restores the device); apply through one history
/// step and undo restores everything.
pub fn apply_recipe(
    project: &mut Project,
    target: RecipeTarget,
    recipe: MasteringRecipe,
    replace_limiters: bool,
) -> Result<AppliedRecipe, String> {
    let plan = plan_recipe(project, target, recipe, replace_limiters)?;
    if plan.duplicate_limiter && !replace_limiters {
        return Err(format!(
            "{} already has a limiter. replace the existing limiter or cancel.",
            match target {
                RecipeTarget::Master => "the master chain",
                RecipeTarget::Track(_) => "this chain",
            }
        ));
    }
    let mut used = used_device_uids(project);
    let new_effects = build_recipe_effects(recipe, &mut used);
    let module_ids = new_effects
        .iter()
        .map(|effect| effect.uid)
        .collect::<Vec<_>>();
    let removed: HashSet<u64> = plan.removed_uids.iter().copied().collect();
    match target {
        RecipeTarget::Master => {
            if !removed.is_empty() {
                project
                    .master
                    .effects
                    .retain(|effect| !removed.contains(&effect.uid));
            }
            project.master.effects.extend(new_effects);
        }
        RecipeTarget::Track(id) => {
            let track = project
                .tracks
                .iter_mut()
                .find(|track| track.id == id)
                .ok_or("the selected track is unavailable")?;
            // Compute the explicit order before changing the model. Appending
            // after every existing device means a track with plug-ins keeps
            // its old order and places the recipe last.
            let needs_explicit_chain = track.device_chain.is_some()
                || !track.live_inserts.is_empty()
                || !track.racks.is_empty();
            let mut chain = needs_explicit_chain.then(|| track.resolved_device_chain());
            if !removed.is_empty() {
                track
                    .effects
                    .retain(|effect| !removed.contains(&effect.uid));
                if let Some(chain) = &mut chain {
                    chain
                        .effects
                        .retain(|entry| !matches!(entry, crate::model::TrackEffectRef::Builtin(uid) if removed.contains(uid)));
                }
            }
            track.effects.extend(new_effects);
            if let Some(chain) = &mut chain {
                chain.effects.extend(
                    module_ids
                        .iter()
                        .copied()
                        .map(crate::model::TrackEffectRef::Builtin),
                );
                track.device_chain = Some(chain.clone());
            }
        }
    }
    Ok(AppliedRecipe { plan, module_ids })
}

/// Export the current master effect list as an existing-format `rack/audio`
/// device preset (`.rustypreset`). The rack has one transparent serial chain
/// and no macros. This is a saveable variation of ordinary devices; loading
/// it back needs only the existing preset format.
pub fn master_chain_preset(
    effects: &[BuiltinEffect],
    name: impl Into<String>,
) -> Result<DevicePreset, String> {
    let name = name.into();
    if effects.is_empty() {
        return Err("the master chain is empty; add devices first".into());
    }
    if effects.len() > MAX_SERIAL_EFFECTS {
        return Err(format!(
            "the master chain has {} devices; a preset carries at most {MAX_SERIAL_EFFECTS}",
            effects.len()
        ));
    }
    if effects.iter().any(|effect| effect.sidechain.is_some()) {
        return Err("a keyed effect cannot be saved as a portable master variation".into());
    }
    let rack = DeviceRack {
        uid: fresh_effect_uid(),
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![RackChain {
            uid: fresh_effect_uid(),
            name: "Master chain".into(),
            volume: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            selector_zone: None,
            key_zone: None,
            velocity_zone: None,
            instrument: None,
            devices: effects
                .iter()
                .cloned()
                .map(|effect| RackDevice::Builtin(Box::new(effect)))
                .collect(),
        }],
        macros: std::array::from_fn(|_| RackMacro::default()),
    };
    // A rack with a duplicate or zero ID must not be saved as a preset.
    if rack.chains[0].devices.iter().any(|device| match device {
        RackDevice::Builtin(effect) => effect.uid == 0,
        _ => true,
    }) {
        return Err("every master effect needs a unique nonzero device id".into());
    }
    rack.validate()?;
    let mut preset = rack_preset(&rack, name);
    preset.tags = vec!["master chain".into()];
    preset.validate()?;
    Ok(preset)
}

/// Read the serial built-in chain from an existing-format rack preset for
/// insertion on the master. Parallel branches, nested racks, macros, plug-ins,
/// instruments, sidechains and missing/oversized chains are rejected before
/// anything is returned.
pub fn master_variation_effects(
    preset: &DevicePreset,
    used: &mut HashSet<u64>,
) -> Result<Vec<BuiltinEffect>, String> {
    let family = preset.validate()?;
    if !matches!(family, PresetFamily::Rack(RackKind::Audio)) {
        return Err("a master variation needs a rack/audio preset".into());
    }
    let rack = preset
        .rack
        .as_ref()
        .ok_or("the preset has no rack payload")?;
    let devices = rack
        .transparent_audio_chain()
        .ok_or("a master variation must be one serial chain with no macros or parallel branches")?;
    if devices.len() > MAX_SERIAL_EFFECTS {
        return Err(format!(
            "the variation has {} devices; the master fits at most {MAX_SERIAL_EFFECTS}",
            devices.len()
        ));
    }
    let mut effects = Vec::with_capacity(devices.len());
    for device in devices {
        let RackDevice::Builtin(effect) = device else {
            return Err("a master variation can only carry built-in effects; plug-ins and nested racks stay on tracks".into());
        };
        if effect.sidechain.is_some() {
            return Err("a keyed effect cannot load on the master".into());
        }
        let mut copy = effect.as_ref().clone();
        copy.uid = unique_uid(used);
        effects.push(copy);
    }
    Ok(effects)
}

/// Validate a parsed variation against the existing master chain without mutation.
pub fn validate_master_variation(
    project: &Project,
    effects: &[BuiltinEffect],
    replace_limiters: bool,
) -> Result<(), String> {
    let has_limiter = effects
        .iter()
        .any(|effect| effect.kind == BuiltinEffectKind::Limiter);
    let existing_limiters: Vec<u64> = project
        .master
        .effects
        .iter()
        .filter(|effect| effect.kind == BuiltinEffectKind::Limiter)
        .map(|effect| effect.uid)
        .collect();
    if has_limiter && !existing_limiters.is_empty() && !replace_limiters {
        return Err("the master chain already has a limiter. replace it or cancel.".into());
    }
    if has_limiter && replace_limiters {
        validate_limiter_replacement(project, &project.master.effects)?;
    }
    let removed: HashSet<u64> = if has_limiter && replace_limiters {
        existing_limiters.into_iter().collect()
    } else {
        HashSet::new()
    };
    let final_len = project
        .master
        .effects
        .iter()
        .filter(|effect| !removed.contains(&effect.uid))
        .count()
        + effects.len();
    if final_len > MAX_SERIAL_EFFECTS {
        return Err(format!(
            "that would make {final_len} master devices; the master fits at most {MAX_SERIAL_EFFECTS}"
        ));
    }
    Ok(())
}

/// Apply a saved rack/audio preset as a master variation with fresh IDs.
pub fn apply_master_variation(
    project: &mut Project,
    preset: &DevicePreset,
    replace_limiters: bool,
) -> Result<Vec<u64>, String> {
    let mut used = used_device_uids(project);
    let effects = master_variation_effects(preset, &mut used)?;
    validate_master_variation(project, &effects, replace_limiters)?;
    let removed: HashSet<u64> =
        if replace_limiters && effects.iter().any(|e| e.kind == BuiltinEffectKind::Limiter) {
            project
                .master
                .effects
                .iter()
                .filter(|e| e.kind == BuiltinEffectKind::Limiter)
                .map(|e| e.uid)
                .collect()
        } else {
            HashSet::new()
        };
    let module_ids = effects.iter().map(|effect| effect.uid).collect::<Vec<_>>();
    if !removed.is_empty() {
        project
            .master
            .effects
            .retain(|effect| !removed.contains(&effect.uid));
    }
    project.master.effects.extend(effects);
    Ok(module_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_recipe_settings_are_applied_in_release_too() {
        let mut checked = 0;
        for recipe in MasteringRecipe::ALL {
            let def = recipe.def();
            let effects = recipe_effects(recipe);
            for (index, module) in def.modules.iter().enumerate() {
                for &(param, expected) in module.fixed {
                    // Control defaults intentionally override fixed settings.
                    if def.controls.iter().flat_map(|c| c.mappings).any(|mapping| {
                        usize::from(mapping.module) == index && mapping.param == param
                    }) {
                        continue;
                    }
                    let actual = effects[index].param_values()[usize::from(param)];
                    assert!(
                        (actual - expected).abs() < 1e-4,
                        "{} module {index}, param {param}: expected {expected}, got {actual}",
                        def.name
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "the fixture must cover fixed settings");
    }

    fn sine_project(rate: u32) -> Project {
        let mut project = Project::new("recipe test", crate::Tempo::default());
        let mut track = crate::Track::new(1, "Synth", TrackKind::Midi);
        track.volume = 0.5;
        project.tracks.push(track);
        let _ = rate;
        project
    }

    #[test]
    fn every_recipe_control_maps_onto_a_real_parameter_of_its_declared_module() {
        for recipe in MasteringRecipe::ALL {
            let def = recipe.def();
            assert!(!def.name.is_empty());
            assert!(def.modules.len() <= MAX_SERIAL_EFFECTS);
            assert!(!def.controls.is_empty() && def.controls.len() <= 4);
            for module in def.modules {
                for &(param, value) in module.fixed {
                    assert!(
                        crate::params::effect_param_info(module.kind, param).is_some(),
                        "{} fixed param {param} is not on {:?}",
                        def.name,
                        module.kind
                    );
                    let info = crate::params::effect_param_info(module.kind, param).unwrap();
                    assert!(
                        value >= info.min && value <= info.max,
                        "{} fixed value {value} outside {} for {param}",
                        def.name,
                        info.name
                    );
                }
            }
            for control in def.controls {
                assert!(!control.label.is_empty());
                assert!(!control.help.is_empty());
                assert!(control.default >= control.min && control.default <= control.max);
                assert!(!control.mappings.is_empty());
                for mapping in control.mappings {
                    let module = def
                        .modules
                        .get(usize::from(mapping.module))
                        .expect("mapping module index");
                    let info = crate::params::effect_param_info(module.kind, mapping.param)
                        .expect("mapped real parameter");
                    assert!(
                        mapping.target_min >= info.min && mapping.target_min <= info.max,
                        "{} {} min target outside {}",
                        def.name,
                        control.label,
                        info.name
                    );
                    assert!(
                        mapping.target_max >= info.min && mapping.target_max <= info.max,
                        "{} {} max target outside {}",
                        def.name,
                        control.label,
                        info.name
                    );
                }
            }
            for (name, reason) in MasteringRecipe::WITHHELD {
                assert!(!name.is_empty() && !reason.is_empty());
            }
        }
    }

    #[test]
    fn every_control_changes_real_processing_from_its_neutral_or_default() {
        for recipe in MasteringRecipe::ALL {
            let effects = recipe_effects(recipe);
            assert_eq!(effects.len(), recipe.def().modules.len());
            let mut module_ids = HashSet::new();
            for effect in &effects {
                assert_ne!(effect.uid, 0);
                assert!(module_ids.insert(effect.uid), "fresh unique ids");
                assert!(effect.enabled);
                assert!(effect.sidechain.is_none());
                assert_ne!(effect.kind, BuiltinEffectKind::Spectrum);
                assert_ne!(effect.kind, BuiltinEffectKind::Tuner);
            }
            for (index, control) in recipe.def().controls.iter().enumerate() {
                let mut low = effects.clone();
                let mut high = effects.clone();
                assert!(apply_recipe_control(&mut low, recipe, index, control.min));
                assert!(apply_recipe_control(&mut high, recipe, index, control.max));
                let low_values: Vec<_> = low.iter().map(BuiltinEffect::param_values).collect();
                let high_values: Vec<_> = high.iter().map(BuiltinEffect::param_values).collect();
                assert_ne!(
                    low_values,
                    high_values,
                    "{} control {} does not change any effect parameter",
                    recipe.def().name,
                    control.label
                );
                let read_back = read_recipe_control(&high, recipe, index)
                    .expect("control reads back from the inserted chain");
                assert!(
                    (read_back - control.max).abs() < 1e-3,
                    "{} {} read back {read_back} vs {}",
                    recipe.def().name,
                    control.label,
                    control.max
                );
            }
        }
    }

    #[test]
    fn recipe_targets_are_validated_before_any_mutation() {
        let mut project = sine_project(48_000);
        let before = project.clone();
        // Master recipes refuse a track; bus recipes refuse the master.
        assert!(
            plan_recipe(
                &project,
                RecipeTarget::Track(1),
                MasteringRecipe::CleanFinish,
                false
            )
            .is_err()
        );
        assert!(
            plan_recipe(
                &project,
                RecipeTarget::Master,
                MasteringRecipe::DrumGlue,
                false
            )
            .is_err()
        );
        assert!(
            apply_recipe(
                &mut project,
                RecipeTarget::Master,
                MasteringRecipe::DrumGlue,
                false
            )
            .is_err()
        );
        assert_eq!(project, before);
        // Unknown track.
        assert!(
            apply_recipe(
                &mut project,
                RecipeTarget::Track(99),
                MasteringRecipe::DrumGlue,
                false
            )
            .is_err()
        );
        assert_eq!(project, before);
        // Frozen track is refused.
        project.tracks[0].frozen = Some(crate::FrozenRender {
            path: "frozen.wav".into(),
            frames: 100,
        });
        assert!(
            apply_recipe(
                &mut project,
                RecipeTarget::Track(1),
                MasteringRecipe::DrumGlue,
                false
            )
            .is_err()
        );
        assert_eq!(project.tracks[0].effects.len(), 0);
        // Return tracks are not bus destinations.
        project.tracks[0].frozen = None;
        project
            .tracks
            .push(crate::Track::new(2, "A Return", TrackKind::Return));
        assert!(
            apply_recipe(
                &mut project,
                RecipeTarget::Track(2),
                MasteringRecipe::DrumGlue,
                false
            )
            .is_err()
        );
        assert!(project.tracks[1].effects.is_empty());
    }

    #[test]
    fn recipe_labels_follow_individual_inserts_through_edits_and_reopen() {
        for recipe in MasteringRecipe::ALL {
            let mut effects = recipe_effects(recipe);
            effects.reverse();
            effects[0].enabled = false;
            let json = serde_json::to_value(&effects).unwrap();
            for entry in json.as_array().unwrap() {
                assert_eq!(entry["mastering_recipe"], recipe.def().name);
            }
            let reopened: Vec<BuiltinEffect> = serde_json::from_value(json).unwrap();
            assert_eq!(reopened, effects);
        }
        let plain = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        let value = serde_json::to_value(&plain).unwrap();
        assert!(value.get("mastering_recipe").is_none());
        assert_eq!(
            serde_json::from_value::<BuiltinEffect>(value).unwrap(),
            plain
        );
    }

    #[test]
    fn master_recipe_inserts_serial_builtins_with_fresh_ids_and_survives_json_round_trip() {
        let mut project = sine_project(48_000);
        project.master.volume = 0.8;
        let applied = apply_recipe(
            &mut project,
            RecipeTarget::Master,
            MasteringRecipe::CleanFinish,
            false,
        )
        .unwrap();
        assert_eq!(project.master.effects.len(), 3);
        assert_eq!(project.master.volume, 0.8);
        assert_eq!(
            project
                .master
                .effects
                .iter()
                .map(|e| e.kind)
                .collect::<Vec<_>>(),
            vec![
                BuiltinEffectKind::Eq3,
                BuiltinEffectKind::Compressor,
                BuiltinEffectKind::Limiter
            ]
        );
        assert_eq!(
            project
                .master
                .effects
                .iter()
                .map(|e| e.uid)
                .collect::<Vec<_>>(),
            applied.module_ids
        );
        assert_eq!(project.master.effects[2].beat.ceiling_db, -1.0);
        let json = String::from_utf8(crate::project_to_json(&project, false).unwrap()).unwrap();
        let opened: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(
            opened.master, project.master,
            "touched modules save and reopen"
        );
        assert_eq!(opened, project);
    }

    #[test]
    fn dormant_device_references_remain_reserved_for_new_recipe_ids() {
        let mut project = sine_project(48_000);
        project.master.automation.push(crate::AutomationLane::new(
            AutomationTarget::MasterDevice {
                device_uid: 123,
                param: 0,
            },
        ));
        project.tracks[0]
            .automation
            .push(crate::AutomationLane::new(AutomationTarget::DeviceParam {
                device_uid: 124,
                param: 0,
            }));
        project.tracks[0].device_chain = Some(crate::model::TrackDeviceChain {
            instrument: Some(125),
            instrument_rack: Some(126),
            effects: vec![
                crate::model::TrackEffectRef::Builtin(127),
                crate::model::TrackEffectRef::Plugin(128),
                crate::model::TrackEffectRef::Rack(129),
            ],
        });
        project.midi_mappings.push(crate::midi_map::MidiMapping {
            port: "Test".into(),
            channel: Some(1),
            control: crate::midi_map::MidiControl::Cc(21),
            mode: crate::midi_map::MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: crate::midi_map::MidiTakeover::default(),
            target: MidiTarget::Param(AutomationTarget::MasterDevice {
                device_uid: 130,
                param: 0,
            }),
        });
        let mut used = used_device_uids(&project);
        for id in 123..=130 {
            assert!(used.contains(&id), "missing dormant reference {id}");
        }
        let effects = build_recipe_effects(MasteringRecipe::CleanFinish, &mut used);
        assert!(
            effects
                .iter()
                .all(|effect| !(123..=130).contains(&effect.uid))
        );
    }

    #[test]
    fn ambiguous_limiter_ids_cannot_remove_other_master_devices() {
        for id in [0, 42] {
            let mut project = sine_project(48_000);
            let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
            eq.uid = id;
            let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
            limiter.uid = id;
            project.master.effects = vec![eq, limiter];
            let before = project.clone();
            let result = apply_recipe(
                &mut project,
                RecipeTarget::Master,
                MasteringRecipe::CleanFinish,
                true,
            );
            assert!(result.is_err(), "ambiguous limiter ID {id} must be refused");
            assert_eq!(project, before, "refusal must not change any project data");

            let preset =
                master_chain_preset(&recipe_effects(MasteringRecipe::Punch), "punch").unwrap();
            let result = apply_master_variation(&mut project, &preset, true);
            assert!(
                result.is_err(),
                "ambiguous variation limiter ID {id} must be refused"
            );
            assert_eq!(
                project, before,
                "variation refusal must not change any project data"
            );
        }
    }

    #[test]
    fn limiter_id_colliding_with_other_track_is_refused_without_mutation() {
        let mut project = sine_project(48_000);
        let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        limiter.uid = 42;
        project.master.effects.push(limiter);
        let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        eq.uid = 42;
        project.tracks[0].effects.push(eq);
        let before = project.clone();
        assert!(
            plan_recipe(
                &project,
                RecipeTarget::Master,
                MasteringRecipe::CleanFinish,
                true
            )
            .is_err()
        );
        assert!(
            apply_recipe(
                &mut project,
                RecipeTarget::Master,
                MasteringRecipe::CleanFinish,
                true
            )
            .is_err()
        );
        assert_eq!(project, before);
    }

    #[test]
    fn limiter_id_colliding_with_native_instrument_is_refused_without_mutation() {
        let mut project = sine_project(48_000);
        let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        limiter.uid = 42;
        project.master.effects.push(limiter);
        let mut instrument = crate::BuiltinInstrument::native(crate::SYN1_BANK, "test", vec![0.4]);
        instrument.uid = 42;
        project.tracks[0].instrument = Some(instrument);
        let mut instrument_only = project.clone();
        instrument_only.master.effects.clear();
        assert!(used_device_uids(&instrument_only).contains(&42));
        let before = project.clone();
        assert!(
            apply_recipe(
                &mut project,
                RecipeTarget::Master,
                MasteringRecipe::CleanFinish,
                true
            )
            .is_err()
        );
        assert_eq!(project, before);
    }

    #[test]
    fn master_limiter_preview_counts_session_and_dormant_take_envelopes() {
        let mut project = sine_project(48_000);
        project.tracks[0].kind = TrackKind::Audio;
        let limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        let uid = limiter.uid;
        project.master.effects.push(limiter);
        let envelope = crate::model::ClipEnvelope {
            lane: crate::AutomationLane::new(AutomationTarget::MasterDevice {
                device_uid: uid,
                param: P::Ceiling as u16,
            }),
            loop_ticks: None,
        };
        let clip = crate::Clip {
            id: 100,
            start: crate::MusicalTime::ZERO,
            duration: crate::MusicalTime::from_ticks(crate::PPQ),
            kind: crate::ClipKind::Audio(crate::AudioClip::new("take.wav".into())),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: vec![envelope],
            session_capture: None,
            take_id: None,
        };
        project.tracks[0].session_slots.insert(1, clip.clone());
        project.tracks[0].take_lanes.push(crate::model::TakeLane {
            id: 101,
            take: crate::Clip { id: 102, ..clip },
            partial: false,
        });
        project
            .clone()
            .prepare_session()
            .expect("valid session and audio take");
        let plan = plan_recipe(
            &project,
            RecipeTarget::Master,
            MasteringRecipe::CleanFinish,
            true,
        )
        .unwrap();
        assert_eq!(plan.affected_automation_lanes, 2);
        let before = project.tracks[0].clone();
        apply_recipe(
            &mut project,
            RecipeTarget::Master,
            MasteringRecipe::CleanFinish,
            true,
        )
        .unwrap();
        assert_eq!(project.tracks[0], before, "references stay intact for undo");
    }

    #[test]
    fn existing_limiter_requires_explicit_replace_and_preserves_automation_and_mappings() {
        let mut project = sine_project(48_000);
        let mut old_limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        old_limiter.beat.ceiling_db = -3.0;
        let old_uid = old_limiter.uid;
        project.master.effects.push(old_limiter);
        let mut lane = crate::AutomationLane::new(crate::AutomationTarget::MasterDevice {
            device_uid: old_uid,
            param: P::Ceiling as u16,
        });
        lane.set_point(crate::MusicalTime::ZERO, 0.5);
        project.master.automation.push(lane);
        let mapping = crate::midi_map::MidiMapping {
            port: "Test".into(),
            channel: Some(1),
            control: crate::midi_map::MidiControl::Cc(21),
            mode: crate::midi_map::MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: crate::midi_map::MidiTakeover::default(),
            target: crate::midi_map::MidiTarget::Param(crate::AutomationTarget::MasterDevice {
                device_uid: old_uid,
                param: P::Ceiling as u16,
            }),
        };
        project.midi_mappings.push(mapping);

        let plan = plan_recipe(
            &project,
            RecipeTarget::Master,
            MasteringRecipe::CleanFinish,
            false,
        )
        .unwrap();
        assert!(plan.duplicate_limiter);
        assert_eq!(plan.removed.len(), 0);
        assert_eq!(plan.final_order.len(), 4);
        let before = project.clone();
        assert!(
            apply_recipe(
                &mut project,
                RecipeTarget::Master,
                MasteringRecipe::CleanFinish,
                false
            )
            .is_err()
        );
        assert_eq!(
            project, before,
            "duplicate limiter is refused without explicit replace"
        );

        let plan = plan_recipe(
            &project,
            RecipeTarget::Master,
            MasteringRecipe::CleanFinish,
            true,
        )
        .unwrap();
        assert_eq!(plan.removed, vec![BuiltinEffectKind::Limiter]);
        assert_eq!(plan.affected_automation_lanes, 1);
        assert_eq!(plan.affected_midi_mappings, 1);
        assert_eq!(
            plan.final_order,
            vec![
                BuiltinEffectKind::Eq3,
                BuiltinEffectKind::Compressor,
                BuiltinEffectKind::Limiter,
            ]
        );
        let applied = apply_recipe(
            &mut project,
            RecipeTarget::Master,
            MasteringRecipe::CleanFinish,
            true,
        )
        .unwrap();
        assert_eq!(project.master.effects.len(), 3);
        assert!(
            project
                .master
                .effects
                .iter()
                .all(|effect| effect.uid != old_uid)
        );
        assert!(
            project
                .master
                .effects
                .iter()
                .any(|effect| effect.kind == BuiltinEffectKind::Limiter)
        );
        // Automation and mappings are kept, not secretly deleted; the lane
        // still names the old uid until undo restores that device.
        assert_eq!(project.master.automation.len(), 1);
        assert_eq!(project.midi_mappings.len(), 1);
        assert_eq!(
            project
                .master
                .effects
                .iter()
                .map(|e| e.uid)
                .collect::<Vec<_>>(),
            applied.module_ids
        );
    }

    #[test]
    fn existing_chain_without_limiter_appends_after_kept_devices_and_rejects_capacity() {
        let mut project = sine_project(48_000);
        project
            .master
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
        let plan = plan_recipe(
            &project,
            RecipeTarget::Master,
            MasteringRecipe::CleanFinish,
            false,
        )
        .unwrap();
        assert!(!plan.duplicate_limiter);
        // Existing Eq3 is kept and the recipe appends after it.
        assert_eq!(plan.kept, vec![BuiltinEffectKind::Eq3]);
        assert_eq!(plan.final_order.len(), 4);
        let applied = apply_recipe(
            &mut project,
            RecipeTarget::Master,
            MasteringRecipe::CleanFinish,
            false,
        )
        .unwrap();
        assert_eq!(project.master.effects.len(), 4);
        assert_eq!(project.master.effects[0].kind, BuiltinEffectKind::Eq3);
        assert_eq!(project.master.effects[3].uid, applied.module_ids[2]);
        // Without an existing limiter a track recipe appends after existing effects.
        let mut project = sine_project(48_000);
        project.tracks[0]
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Delay));
        let applied = apply_recipe(
            &mut project,
            RecipeTarget::Track(1),
            MasteringRecipe::DrumGlue,
            false,
        )
        .unwrap();
        assert_eq!(project.tracks[0].effects[0].kind, BuiltinEffectKind::Delay);
        assert_eq!(project.tracks[0].effects[1].kind, BuiltinEffectKind::Glue);
        assert_eq!(project.tracks[0].effects[1].uid, applied.module_ids[0]);
        // Filling past 8 devices fails without mutation.
        while project.tracks[0].effects.len() < MAX_SERIAL_EFFECTS {
            project.tracks[0]
                .effects
                .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
        }
        let before = project.clone();
        assert!(
            apply_recipe(
                &mut project,
                RecipeTarget::Track(1),
                MasteringRecipe::EvenLevel,
                false
            )
            .is_err()
        );
        assert_eq!(project, before);
    }

    #[test]
    fn bus_chain_after_plugins_keeps_explicit_chain_and_appends_last() {
        let mut project = sine_project(48_000);
        project.tracks[0].kind = TrackKind::Audio;
        project.tracks[0].live_inserts.push(crate::ClapLiveInsert {
            uid: 77,
            bundle: "test.clap".into(),
            class_id: "test.class".into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        });
        let applied = apply_recipe(
            &mut project,
            RecipeTarget::Track(1),
            MasteringRecipe::DrumGlue,
            false,
        )
        .unwrap();
        let track = &project.tracks[0];
        let chain = track
            .device_chain
            .as_ref()
            .expect("explicit order preserved");
        assert_eq!(
            chain.effects.last().copied(),
            Some(crate::TrackEffectRef::Builtin(applied.module_ids[0]))
        );
        assert!(chain.effects.contains(&crate::TrackEffectRef::Plugin(77)));
    }

    #[test]
    fn master_variation_round_trips_through_existing_rack_preset_format() {
        let mut project = sine_project(48_000);
        apply_recipe(
            &mut project,
            RecipeTarget::Master,
            MasteringRecipe::Punch,
            false,
        )
        .unwrap();
        let preset = master_chain_preset(&project.master.effects, "my punch").unwrap();
        assert_eq!(preset.family(), Some(PresetFamily::Rack(RackKind::Audio)));
        preset.validate().unwrap();
        // Save/reopen the preset document itself.
        let json = serde_json::to_string(&preset).unwrap();
        let reopened: DevicePreset = serde_json::from_str(&json).unwrap();
        assert_eq!(reopened, preset);
        // Parallel branches and plug-ins are rejected before mutation.
        let mut parallel = preset.clone();
        let mut rack = parallel.rack.clone().unwrap();
        let mut second = rack.chains[0].clone();
        second.uid = fresh_effect_uid();
        for device in &mut second.devices {
            if let RackDevice::Builtin(effect) = device {
                effect.uid = fresh_effect_uid();
            }
        }
        rack.chains.push(second);
        rack.validate().unwrap();
        parallel.rack = Some(rack);
        parallel.validate().unwrap();
        // Two identical chains are no longer transparent, and their duplicate
        // device ids fail preset validation before the serial check.
        assert!(master_variation_effects(&parallel, &mut HashSet::new()).is_err());
        let mut target = sine_project(48_000);
        let ids = apply_master_variation(&mut target, &preset, false).unwrap();
        assert_eq!(target.master.effects.len(), 2);
        assert_eq!(target.master.effects[0].kind, BuiltinEffectKind::Glue);
        assert_eq!(target.master.effects[1].kind, BuiltinEffectKind::Limiter);
        assert_eq!(
            target
                .master
                .effects
                .iter()
                .map(|e| e.uid)
                .collect::<Vec<_>>(),
            ids
        );
        assert!(
            ids.iter()
                .all(|uid| project.master.effects.iter().all(|e| e.uid != *uid))
        );
        // Duplicate limiter on loading a variation needs explicit replace.
        let before_second = target.clone();
        assert!(apply_master_variation(&mut target, &preset, false).is_err());
        assert_eq!(target, before_second);
        let new_ids = apply_master_variation(&mut target, &preset, true).unwrap();
        assert_eq!(
            target.master.effects.len(),
            3,
            "old limiter replaced, old glue kept"
        );
        assert_eq!(target.master.effects[0].kind, BuiltinEffectKind::Glue);
        assert_eq!(target.master.effects[1].kind, BuiltinEffectKind::Glue);
        assert_eq!(target.master.effects[2].kind, BuiltinEffectKind::Limiter);
        assert_eq!(
            target.master.effects[1..]
                .iter()
                .map(|e| e.uid)
                .collect::<Vec<_>>(),
            new_ids
        );
        let _ = project;
    }

    #[test]
    fn plan_and_apply_cover_every_offered_recipe_and_keep_neutral_controls_neutral() {
        // Every control has a neutral or conservative default; Width 100 and
        // Bass mono 0 keep Stereo Check transparent at its defaults.
        let effects = recipe_effects(MasteringRecipe::StereoCheck);
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].utility.width, 1.0);
        assert_eq!(effects[0].utility.bass_mono_hz, 0.0);
        assert_eq!(effects[0].utility.gain_db, 0.0);
        let width = read_recipe_control(&effects, MasteringRecipe::StereoCheck, 0).unwrap();
        assert!((width - 100.0).abs() < 1e-3);
        // Every applicable recipe applies to its declared destination.
        for recipe in MasteringRecipe::ALL {
            let mut project = sine_project(48_000);
            let target = if recipe.destination() == RecipeDestination::Master {
                RecipeTarget::Master
            } else {
                RecipeTarget::Track(1)
            };
            let applied = apply_recipe(&mut project, target, recipe, false)
                .unwrap_or_else(|error| panic!("{}: {error}", recipe.def().name));
            assert_eq!(applied.module_ids.len(), recipe.def().modules.len());
            assert_eq!(
                project.master.effects.len(),
                usize::from(target.is_master()) * recipe.def().modules.len()
            );
        }
    }
}
