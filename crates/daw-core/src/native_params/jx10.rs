// SPDX-License-Identifier: GPL-3.0-or-later
//! Original mda/JUCE metadata; see THIRD_PARTY_NOTICES.md for attribution.

use super::{NativePage, NativeParamSpec, fmt_bipolar, fmt_percent};

const MODES: [&str; 8] = [
    "POLY", "POLY", "P-LEGATO", "P-GLIDE", "MONO", "MONO", "M-LEGATO", "M-GLIDE",
];

pub const SPECS: &[NativeParamSpec] = &[
    NativeParamSpec {
        name: "Oscillator mix",
        short: "OSC MIX",
        help: "Level of oscillator 2 against oscillator 1",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Oscillator 2 tune",
        short: "OSC TUNE",
        help: "Oscillator 2 pitch in semitones",
        format: |value| format!("{:+}st", (48.0 * value).floor() as i32 - 24),
    },
    NativeParamSpec {
        name: "Oscillator 2 fine",
        short: "OSC FINE",
        help: "Oscillator 2 fine detune in cents",
        format: |value| {
            let cent = 15.876 * value - 7.938;
            format!("{:+.1}c", 0.1 * (cent * cent * cent).floor())
        },
    },
    NativeParamSpec {
        name: "Mode",
        short: "MODE",
        help: "Poly or mono, with legato or glide",
        format: |value| MODES[((7.9 * value) as usize).min(7)].to_string(),
    },
    NativeParamSpec {
        name: "Glide rate",
        short: "GLIDE",
        help: "Portamento time. Zero turns glide off",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Glide bend",
        short: "BEND",
        help: "Every note scoops in from this many semitones",
        format: |value| {
            let bend = 6.604 * value - 3.302;
            format!("{:+.1}st", bend * bend * bend)
        },
    },
    NativeParamSpec {
        name: "Filter frequency",
        short: "VCF FREQ",
        help: "Filter cutoff, which also tracks the keyboard",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Filter resonance",
        short: "VCF RESO",
        help: "Filter resonance",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Filter envelope amount",
        short: "VCF ENV",
        help: "How far the filter envelope moves the cutoff, up or down",
        format: fmt_bipolar,
    },
    NativeParamSpec {
        name: "Filter LFO amount",
        short: "VCF LFO",
        help: "LFO wobble on the cutoff",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Filter velocity",
        short: "VCF VEL",
        help: "Velocity to cutoff. Fully left turns velocity off",
        format: |value| {
            if value < 0.05 {
                "OFF".into()
            } else {
                format!("{:+.0}", (value - 0.5) * 200.0)
            }
        },
    },
    NativeParamSpec {
        name: "Filter attack",
        short: "F ATT",
        help: "Filter envelope attack",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Filter decay",
        short: "F DEC",
        help: "Filter envelope decay",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Filter sustain",
        short: "F SUS",
        help: "Filter envelope sustain level",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Filter release",
        short: "F REL",
        help: "Filter envelope release",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Amp attack",
        short: "A ATT",
        help: "Volume envelope attack",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Amp decay",
        short: "A DEC",
        help: "Volume envelope decay",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Amp sustain",
        short: "A SUS",
        help: "Volume envelope sustain level",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Amp release",
        short: "A REL",
        help: "Volume envelope release",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "LFO rate",
        short: "LFO RATE",
        help: "LFO speed",
        format: |value| format!("{:.2}Hz", (7.0 * value - 4.0).exp()),
    },
    NativeParamSpec {
        name: "Vibrato / PWM",
        short: "VIB/PWM",
        help: "Right of centre is vibrato; left of centre is pulse-width modulation",
        format: |value| {
            if value < 0.5 {
                format!("PWM {:.0}", (0.5 - value) * 200.0)
            } else {
                format!("VIB {:.0}", (value - 0.5) * 200.0)
            }
        },
    },
    NativeParamSpec {
        name: "Noise",
        short: "NOISE",
        help: "White noise mixed into the filter",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Octave",
        short: "OCTAVE",
        help: "Transpose by octaves",
        format: |value| format!("{:+}", (value * 4.9).floor() as i32 - 2),
    },
    NativeParamSpec {
        name: "Tuning",
        short: "TUNE",
        help: "Master tuning in cents",
        format: |value| format!("{:+.0}c", (value - 0.5) * 200.0),
    },
];

pub const PAGES: &[NativePage] = &[
    NativePage {
        label: "osc",
        params: &[0, 1, 2, 21, 3, 4, 5, 22],
    },
    NativePage {
        label: "filter",
        params: &[6, 7, 8, 9, 10, 11, 12, 13],
    },
    NativePage {
        label: "amp",
        params: &[14, 15, 16, 17, 18, 19, 20, 23],
    },
];

/// Values of the original first factory preset; indices are stable.
pub const DEFAULT_VALUES: &[f32] = &[
    1.0, 0.37, 0.25, 0.3, 0.32, 0.5, 0.9, 0.6, 0.12, 0.0, 0.5, 0.9, 0.89, 0.9, 0.73, 0.0, 0.5, 1.0,
    0.71, 0.81, 0.65, 0.0, 0.5, 0.5,
];
