// SPDX-License-Identifier: GPL-3.0-or-later
//! Original mda/JUCE metadata; see THIRD_PARTY_NOTICES.md for attribution.

use super::{NativePage, NativeParamSpec, NativePreset, fmt_bipolar, fmt_percent};

pub fn polyphony(value: f32) -> usize {
    (1 + (31.0 * value).round() as usize).clamp(1, 32)
}

pub const SPECS: &[NativeParamSpec] = &[
    NativeParamSpec {
        name: "Envelope decay",
        short: "DECAY",
        help: "How long a held note rings",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Envelope release",
        short: "RELEASE",
        help: "How fast a note fades after you let go",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Hardness",
        short: "HARD",
        help: "Shifts the sample zones for a brighter or softer tine",
        format: fmt_bipolar,
    },
    NativeParamSpec {
        name: "Treble boost",
        short: "TREBLE",
        help: "Boosts or cuts the top end",
        format: fmt_bipolar,
    },
    NativeParamSpec {
        name: "Modulation",
        short: "MOD",
        help: "Left of centre is auto-pan, right of centre is tremolo",
        format: |value| {
            if value < 0.5 {
                format!("PAN {:.0}", (0.5 - value) * 200.0)
            } else {
                format!("TRM {:.0}", (value - 0.5) * 200.0)
            }
        },
    },
    NativeParamSpec {
        name: "LFO rate",
        short: "RATE",
        help: "Speed of the tremolo or auto-pan",
        format: |value| format!("{:.2}Hz", (6.22 * value - 2.61).exp()),
    },
    NativeParamSpec {
        name: "Velocity sensitivity",
        short: "VEL CRV",
        help: "Velocity curve. The middle is a square-law response",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Stereo width",
        short: "STEREO",
        help: "Key-to-pan spread",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Polyphony",
        short: "POLY",
        help: "Maximum simultaneous notes, 1 to 32",
        format: |value| format!("{}", polyphony(value)),
    },
    NativeParamSpec {
        name: "Fine tuning",
        short: "TUNE",
        help: "Fine tuning in cents",
        format: |value| format!("{:+.0}c", (value - 0.5) * 100.0),
    },
    NativeParamSpec {
        name: "Random tuning",
        short: "RANDOM",
        help: "Per-key random detune",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Overdrive",
        short: "DRIVE",
        help: "Asymmetric pickup overdrive",
        format: fmt_percent,
    },
];

pub const PAGES: &[NativePage] = &[
    NativePage {
        label: "tone",
        params: &[0, 1, 2, 3, 11, 6, 7],
    },
    NativePage {
        label: "mod",
        params: &[4, 5, 9, 10, 8],
    },
];

/// Values of the original first factory preset; indices are stable.
pub const DEFAULT_VALUES: &[f32] = &[
    0.500, 0.500, 0.500, 0.500, 0.500, 0.650, 0.250, 0.500, 0.50, 0.500, 0.146, 0.000,
];

pub const PRESETS: &[NativePreset] = &[
    NativePreset {
        name: "Default",
        values: DEFAULT_VALUES,
    },
    NativePreset {
        name: "Bright",
        values: &[
            0.500, 0.500, 1.000, 0.800, 0.500, 0.650, 0.250, 0.500, 0.50, 0.500, 0.146, 0.500,
        ],
    },
    NativePreset {
        name: "Mellow",
        values: &[
            0.500, 0.500, 0.000, 0.000, 0.500, 0.650, 0.250, 0.500, 0.50, 0.500, 0.246, 0.000,
        ],
    },
    NativePreset {
        name: "Autopan",
        values: &[
            0.500, 0.500, 0.500, 0.500, 0.250, 0.650, 0.250, 0.500, 0.50, 0.500, 0.246, 0.000,
        ],
    },
    NativePreset {
        name: "Tremolo",
        values: &[
            0.500, 0.500, 0.500, 0.500, 0.750, 0.650, 0.250, 0.500, 0.50, 0.500, 0.246, 0.000,
        ],
    },
];
