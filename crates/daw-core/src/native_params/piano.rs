// SPDX-License-Identifier: GPL-3.0-or-later
//! Original mda/JUCE metadata; see THIRD_PARTY_NOTICES.md for attribution.

use super::{NativePage, NativeParamSpec, NativePreset, fmt_bipolar, fmt_percent};

pub fn polyphony(value: f32) -> usize {
    (8 + (24.0 * value).round() as usize).clamp(8, 32)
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
        name: "Hardness offset",
        short: "HARD",
        help: "Shifts the sample keyranges: brighter and smaller, or darker and bigger",
        format: fmt_bipolar,
    },
    NativeParamSpec {
        name: "Velocity to hardness",
        short: "VEL>HARD",
        help: "Harder playing selects brighter samples",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Muffling filter",
        short: "MUFFLE",
        help: "Gentle low-pass filter. Lower is darker",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Velocity to muffling",
        short: "VEL>MUFF",
        help: "Harder playing opens the muffling filter",
        format: fmt_percent,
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
        help: "Key-to-pan spread plus stereo ambience at high settings",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Polyphony",
        short: "POLY",
        help: "Maximum simultaneous notes, 8 to 32",
        format: |value| format!("{}", polyphony(value)),
    },
    NativeParamSpec {
        name: "Fine tuning",
        short: "TUNE",
        help: "Fine tuning in cents",
        format: |value| format!("{:+.0}c", (value - 0.5) * 100.0),
    },
    NativeParamSpec {
        name: "Random detuning",
        short: "RANDOM",
        help: "Per-key random detune, like an untuned piano",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Stretch tuning",
        short: "STRETCH",
        help: "Raises the upper keys the way piano tuners stretch octaves",
        format: fmt_bipolar,
    },
];

pub const PAGES: &[NativePage] = &[
    NativePage {
        label: "tone",
        params: &[0, 1, 2, 3, 4, 5, 6, 7],
    },
    NativePage {
        label: "tune",
        params: &[9, 10, 11, 8],
    },
];

/// Values of the original first factory preset; indices are stable.
pub const DEFAULT_VALUES: &[f32] = &[
    0.500, 0.500, 0.500, 0.5, 0.803, 0.251, 0.376, 0.500, 0.330, 0.500, 0.246, 0.500,
];

pub const PRESETS: &[NativePreset] = &[
    NativePreset {
        name: "mda Piano",
        values: DEFAULT_VALUES,
    },
    NativePreset {
        name: "Plain Piano",
        values: &[
            0.500, 0.500, 0.500, 0.5, 0.751, 0.000, 0.452, 0.000, 0.000, 0.500, 0.000, 0.500,
        ],
    },
    NativePreset {
        name: "Compressed Piano",
        values: &[
            0.902, 0.399, 0.623, 0.5, 1.000, 0.331, 0.299, 0.499, 0.330, 0.500, 0.000, 0.500,
        ],
    },
    NativePreset {
        name: "Dance Piano",
        values: &[
            0.399, 0.251, 1.000, 0.5, 0.672, 0.124, 0.127, 0.249, 0.330, 0.500, 0.283, 0.667,
        ],
    },
    NativePreset {
        name: "Concert Piano",
        values: &[
            0.648, 0.500, 0.500, 0.5, 0.298, 0.602, 0.550, 0.850, 0.356, 0.500, 0.339, 0.660,
        ],
    },
    NativePreset {
        name: "Dark Piano",
        values: &[
            0.500, 0.602, 0.000, 0.5, 0.304, 0.200, 0.336, 0.651, 0.330, 0.500, 0.317, 0.500,
        ],
    },
    NativePreset {
        name: "School Piano",
        values: &[
            0.450, 0.598, 0.626, 0.5, 0.603, 0.500, 0.174, 0.331, 0.330, 0.500, 0.421, 0.801,
        ],
    },
    NativePreset {
        name: "Broken Piano",
        values: &[
            0.050, 0.957, 0.500, 0.5, 0.299, 1.000, 0.000, 0.500, 0.330, 0.450, 0.718, 0.000,
        ],
    },
];
