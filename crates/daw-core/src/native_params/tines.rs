// SPDX-License-Identifier: GPL-3.0-or-later
//! Rusty Tines 73. The order here is also the saved automation order.
use super::{NativePage, NativeParamSpec, NativePreset, fmt_percent};

pub const VELOCITY: usize = 0;
pub const BARK: usize = 1;
pub const BELL: usize = 2;
pub const PICKUP: usize = 3;
pub const DECAY: usize = 4;
pub const RELEASE: usize = 5;
pub const NOISE: usize = 6;
pub const TONE: usize = 7;
pub const BASS: usize = 8;
pub const TREBLE: usize = 9;
pub const DRIVE: usize = 10;
pub const LEVEL: usize = 11;
pub const TREMOLO: usize = 12;
pub const SPEED: usize = 13;
pub const WIDTH: usize = 14;
pub const SPRING: usize = 15;

pub fn hz(x: f32) -> f32 {
    0.25 + 9.75 * x * x
}
pub fn db(x: f32) -> f32 {
    24.0 * x - 12.0
}
pub fn level(x: f32) -> f32 {
    (x / 0.75).powi(2)
}
pub fn release_scale(x: f32) -> f32 {
    2.0_f32.powf(4.0 * x - 2.0)
}

fn eq(x: f32) -> String {
    format!("{:+.1} dB", db(x))
}
const fn param(
    name: &'static str,
    short: &'static str,
    help: &'static str,
    format: super::ParamFormatter,
) -> NativeParamSpec {
    NativeParamSpec {
        name,
        short,
        help,
        format,
    }
}
pub const SPECS: &[NativeParamSpec] = &[
    param(
        "Velocity sensitivity",
        "velocity",
        "Set how strongly your touch changes loudness and strike colour.",
        fmt_percent,
    ),
    param(
        "Bark",
        "bark",
        "Bring the harder recorded strikes in earlier.",
        fmt_percent,
    ),
    param(
        "Bell attack",
        "bell",
        "Emphasise the high chime at the start of each note.",
        fmt_percent,
    ),
    param(
        "Pickup proximity",
        "pickup",
        "Move the pickup closer for a more asymmetric, biting sound.",
        fmt_percent,
    ),
    param(
        "Tine decay",
        "decay",
        "Shorten held notes or let the full recording ring.",
        fmt_percent,
    ),
    param(
        "Damper release",
        "release",
        "Scale the recorded key zone's damping time after lift.",
        |x| format!("{:.2}×", release_scale(x)),
    ),
    param(
        "Key release noise",
        "noise",
        "Mix in the mechanical knock as the key returns.",
        fmt_percent,
    ),
    param(
        "Tone",
        "tone",
        "Tilt the sound from dark to bright before the amp.",
        fmt_percent,
    ),
    param("Bass", "bass", "Cut or boost the low register.", eq),
    param("Treble", "treble", "Cut or boost the upper harmonics.", eq),
    param(
        "Tube drive",
        "drive",
        "Push the preamp into soft saturation.",
        fmt_percent,
    ),
    param(
        "Output level",
        "level",
        "Set the final level after the spring.",
        |x| {
            if x == 0.0 {
                "mute".into()
            } else {
                format!("{:+.1} dB", 20.0 * level(x).log10())
            }
        },
    ),
    param(
        "Stereo tremolo",
        "tremolo",
        "Pulse the left and right speakers in opposite directions.",
        fmt_percent,
    ),
    param(
        "Tremolo speed",
        "speed",
        "Set the rate of the stereo pulse.",
        |x| format!("{:.2} Hz", hz(x)),
    ),
    param(
        "Stereo width",
        "width",
        "Spread the stereo recording and tremolo around the centre.",
        |x| fmt_percent(x * 2.0),
    ),
    param(
        "Spring reverb",
        "spring",
        "Blend in a dispersive spring tank.",
        fmt_percent,
    ),
];
pub const PAGES: &[NativePage] = &[
    NativePage {
        label: "strike",
        params: &[VELOCITY, BARK, BELL, PICKUP],
    },
    NativePage {
        label: "action",
        params: &[DECAY, RELEASE, NOISE, TONE],
    },
    NativePage {
        label: "amp",
        params: &[BASS, TREBLE, DRIVE, LEVEL],
    },
    NativePage {
        label: "space",
        params: &[TREMOLO, SPEED, WIDTH, SPRING],
    },
];
pub const DEFAULT_VALUES: &[f32] = &[
    0.5, 0.5, 0.5, 0.0, 1.0, 0.5, 0.12, 0.5, 0.5, 0.5, 0.0, 0.75, 0.0, 0.62, 0.5, 0.0,
];
pub const PRESETS: &[NativePreset] = &[
    NativePreset {
        name: "1977 Original",
        values: DEFAULT_VALUES,
    },
    NativePreset {
        name: "Midnight Jazz",
        values: &[
            0.44, 0.24, 0.27, 0.10, 0.84, 0.58, 0.19, 0.30, 0.56, 0.40, 0.12, 0.71, 0.14, 0.38,
            0.36, 0.18,
        ],
    },
    NativePreset {
        name: "Warm Soul",
        values: &[
            0.40, 0.53, 0.37, 0.42, 0.87, 0.46, 0.16, 0.41, 0.56, 0.45, 0.43, 0.69, 0.28, 0.53,
            0.45, 0.12,
        ],
    },
    NativePreset {
        name: "Suitcase Stereo",
        values: &[
            0.50, 0.52, 0.55, 0.22, 1.0, 0.53, 0.15, 0.51, 0.51, 0.53, 0.22, 0.71, 0.76, 0.67,
            0.68, 0.13,
        ],
    },
    NativePreset {
        name: "Funk Bark",
        values: &[
            0.32, 0.90, 0.69, 0.79, 0.43, 0.19, 0.40, 0.66, 0.43, 0.54, 0.69, 0.81, 0.0, 0.72,
            0.26, 0.04,
        ],
    },
    NativePreset {
        name: "Dreamy Rhodes",
        values: &[
            0.39, 0.35, 0.79, 0.13, 1.0, 0.87, 0.07, 0.54, 0.45, 0.58, 0.11, 0.71, 0.45, 0.32,
            0.81, 0.69,
        ],
    },
];
