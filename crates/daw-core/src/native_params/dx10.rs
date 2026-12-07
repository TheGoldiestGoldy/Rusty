// SPDX-License-Identifier: GPL-3.0-or-later
//! Original mda/JUCE metadata; see THIRD_PARTY_NOTICES.md for attribution.

use super::{NativePage, NativeParamSpec, fmt_percent};

pub fn ratio(coarse: f32, fine: f32) -> f32 {
    let coarse = (40.1 * coarse * coarse).floor();
    let fine = if fine < 0.5 {
        0.2 * fine * fine
    } else {
        match (8.9 * fine) as i32 {
            4 => 0.25,
            5 => 0.333_333_34,
            6 => 0.50,
            7 => 0.666_666_7,
            _ => 0.75,
        }
    };
    coarse + fine
}

pub const SPECS: &[NativeParamSpec] = &[
    NativeParamSpec {
        name: "Attack",
        short: "ATTACK",
        help: "Carrier attack time",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Decay",
        short: "DECAY",
        help: "Carrier decay time. Fully right holds the note",
        format: |value| {
            if value > 0.98 {
                "HOLD".into()
            } else {
                fmt_percent(value)
            }
        },
    },
    NativeParamSpec {
        name: "Release",
        short: "RELEASE",
        help: "Carrier release time",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Modulator coarse ratio",
        short: "COARSE",
        help: "Modulator frequency ratio, whole steps",
        format: |value| format!("{:.0}", (40.1 * value * value).floor()),
    },
    NativeParamSpec {
        name: "Modulator fine ratio",
        short: "FINE",
        help: "Modulator ratio fine part; the right half snaps to musical fractions",
        format: |value| format!("{:.3}", ratio(0.0, value)),
    },
    NativeParamSpec {
        name: "Modulation initial level",
        short: "MOD INIT",
        help: "Brightness at the start of the note",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Modulation decay",
        short: "MOD DEC",
        help: "How fast the brightness settles",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Modulation sustain",
        short: "MOD SUS",
        help: "Brightness while the note is held",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Modulation release",
        short: "MOD REL",
        help: "How fast the brightness falls after release",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Modulation velocity",
        short: "MOD VEL",
        help: "Harder playing gives a brighter tone",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Vibrato",
        short: "VIBRATO",
        help: "LFO pitch vibrato depth",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Octave",
        short: "OCTAVE",
        help: "Transpose by octaves",
        format: |value| format!("{:+}", (value * 6.9).floor() as i32 - 3),
    },
    NativeParamSpec {
        name: "Fine tune",
        short: "TUNE",
        help: "Fine tuning in cents",
        format: |value| format!("{:+.0}c", (value + value - 1.0) * 100.0),
    },
    NativeParamSpec {
        name: "Waveform",
        short: "WAVE",
        help: "Carrier wave shaping, from sine towards richer shapes",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Modulator through",
        short: "MOD THRU",
        help: "Mixes the modulator itself into the output",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "LFO rate",
        short: "LFO RATE",
        help: "Vibrato speed",
        format: |value| format!("{:.2}Hz", 25.0 * value * value),
    },
];

pub const PAGES: &[NativePage] = &[
    NativePage {
        label: "carrier",
        params: &[0, 1, 2, 13, 11, 12, 10, 15],
    },
    NativePage {
        label: "modulator",
        params: &[3, 4, 5, 6, 7, 8, 9, 14],
    },
];

/// Values of the original first factory preset; indices are stable.
pub const DEFAULT_VALUES: &[f32] = &[
    0.000, 0.650, 0.441, 0.842, 0.329, 0.230, 0.800, 0.050, 0.800, 0.900, 0.000, 0.500, 0.500,
    0.447, 0.000, 0.414,
];
