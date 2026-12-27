// SPDX-License-Identifier: GPL-3.0-or-later
//! Stable project indices, panel units and original factory memories.
use super::{NativePage, NativeParamSpec, NativePreset, fmt_percent};

pub const COUNT: usize = 29;
pub const RATE: usize = 0;
pub const DELAY: usize = 1;
pub const PITCH: usize = 2;
pub const PWM: usize = 3;
pub const SUB: usize = 4;
pub const NOISE: usize = 5;
pub const HP: usize = 6;
pub const CUT: usize = 7;
pub const RES: usize = 8;
pub const ENV: usize = 9;
pub const LFO: usize = 10;
pub const KEY: usize = 11;
pub const LEVEL: usize = 12;
pub const ATTACK: usize = 13;
pub const DECAY: usize = 14;
pub const SUSTAIN: usize = 15;
pub const RELEASE: usize = 16;
pub const DRIFT: usize = 17;
pub const DRIVE: usize = 18;
pub const AIR: usize = 19;
pub const WIDTH: usize = 20;
pub const RANGE: usize = 21;
pub const PULSE: usize = 22;
pub const SAW: usize = 23;
pub const SUB_ON: usize = 24;
pub const GATE: usize = 25;
pub const CHORUS: usize = 26;
pub const PWM_LFO: usize = 27;
pub const INVERT: usize = 28;

pub fn step(v: f32, last: usize) -> usize {
    (v.clamp(0.0, 1.0) * last as f32).round() as usize
}
pub fn rate(v: f32) -> f32 {
    0.05 * 500.0_f32.powf(v)
}
pub fn lfo_delay(v: f32) -> f32 {
    4.0 * v * v
}
pub fn cutoff(v: f32) -> f32 {
    20.0 * 1000.0_f32.powf(v)
}
pub fn attack(v: f32) -> f32 {
    0.0015 * 6000.0_f32.powf(v)
}
pub fn fall(v: f32) -> f32 {
    0.003 * 5000.0_f32.powf(v)
}
/// fall() measures time to -60 dB. The envelope retires at -100 dB.
/// Include the gate smoothing and the longest chorus tap.
pub fn tail_frames(sr: f32, release: f32, envelope: bool) -> u64 {
    let seconds = if envelope {
        fall(release.clamp(0.0, 1.0)) * 1.7
    } else {
        0.0
    };
    ((seconds + 0.04) * sr).ceil() as u64
}
fn time(v: f32) -> String {
    if v < 1.0 {
        format!("{:.0} ms", v * 1000.0)
    } else {
        format!("{v:.1} s")
    }
}
pub const PAGES: &[NativePage] = &[
    NativePage {
        label: "DCO",
        params: &[RANGE, PITCH, PWM, PWM_LFO, PULSE, SAW, SUB_ON, SUB],
    },
    NativePage {
        label: "filter",
        params: &[NOISE, HP, CUT, RES, ENV, INVERT, LFO, KEY],
    },
    NativePage {
        label: "envelope",
        params: &[RATE, DELAY, ATTACK, DECAY, SUSTAIN, RELEASE, GATE, LEVEL],
    },
    NativePage {
        label: "colour",
        params: &[DRIFT, DRIVE, AIR, WIDTH, CHORUS],
    },
];
pub const SPECS: &[NativeParamSpec] = &[
    NativeParamSpec {
        name: "LFO rate",
        short: "rate",
        help: "Set the speed of the triangle wave.",
        format: |v| format!("{:.2} Hz", rate(v)),
    },
    NativeParamSpec {
        name: "LFO delay",
        short: "delay",
        help: "Fade in modulation after the first key goes down.",
        format: |v| time(lfo_delay(v)),
    },
    NativeParamSpec {
        name: "Pitch modulation",
        short: "lfo",
        help: "Add vibrato from the shared LFO.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Pulse width",
        short: "pwm",
        help: "Shape the pulse by hand or set the modulation depth.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Sub level",
        short: "sub",
        help: "Mix in the square wave one octave down.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Noise level",
        short: "noise",
        help: "Add white noise at the filter input.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "High-pass position",
        short: "freq",
        help: "Choose bass boost, flat or one of two low cuts.",
        format: |v| step(v, 3).to_string(),
    },
    NativeParamSpec {
        name: "Filter cutoff",
        short: "cutoff",
        help: "Set the low-pass corner before modulation.",
        format: |v| {
            let f = cutoff(v);
            if f >= 1000.0 {
                format!("{:.1} kHz", f / 1000.0)
            } else {
                format!("{f:.0} Hz")
            }
        },
    },
    NativeParamSpec {
        name: "Resonance",
        short: "res",
        help: "Emphasise the cutoff up to self-oscillation.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Filter envelope",
        short: "env",
        help: "Sweep the cutoff with the shared envelope.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Filter modulation",
        short: "lfo",
        help: "Move the filter with the triangle wave.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Key follow",
        short: "key",
        help: "Raise the cutoff as you play higher notes.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Voice level",
        short: "level",
        help: "Set the level after each filter.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Attack",
        short: "attack",
        help: "Set how long each note takes to rise.",
        format: |v| time(attack(v)),
    },
    NativeParamSpec {
        name: "Decay",
        short: "decay",
        help: "Set the fall time towards the sustain level.",
        format: |v| time(fall(v)),
    },
    NativeParamSpec {
        name: "Sustain",
        short: "sustain",
        help: "Set the envelope level while a key stays down.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Release",
        short: "release",
        help: "Set the fade after you lift a key.",
        format: |v| time(fall(v)),
    },
    NativeParamSpec {
        name: "Voice drift",
        short: "drift",
        help: "Add slow pitch variation up to eight cents.",
        format: |v| format!("{:.1} ct", v * 8.0),
    },
    NativeParamSpec {
        name: "Input drive",
        short: "drive",
        help: "Push the voice mixer into the filter.",
        format: |v| format!("+{:.1} dB", v * 12.0),
    },
    NativeParamSpec {
        name: "Air",
        short: "air",
        help: "Adjust the top end with neutral at fifty percent.",
        format: fmt_percent,
    },
    NativeParamSpec {
        name: "Stereo width",
        short: "width",
        help: "Set chorus spread with normal stereo at one hundred percent.",
        format: |v| format!("{:.0}%", v * 180.0),
    },
    NativeParamSpec {
        name: "Oscillator range",
        short: "range",
        help: "Choose the oscillator octave.",
        format: |v| ["16′", "8′", "4′"][step(v, 2)].into(),
    },
    NativeParamSpec {
        name: "Pulse wave",
        short: "pulse",
        help: "Switch the variable-width pulse on or off.",
        format: |v| ["off", "on"][step(v, 1)].into(),
    },
    NativeParamSpec {
        name: "Sawtooth wave",
        short: "saw",
        help: "Switch the rising ramp on or off.",
        format: |v| ["off", "on"][step(v, 1)].into(),
    },
    NativeParamSpec {
        name: "Sub oscillator",
        short: "sub on",
        help: "Switch the divided square wave on or off.",
        format: |v| ["off", "on"][step(v, 1)].into(),
    },
    NativeParamSpec {
        name: "Amplifier mode",
        short: "mode",
        help: "Choose the envelope or a keyboard gate.",
        format: |v| ["env", "gate"][step(v, 1)].into(),
    },
    NativeParamSpec {
        name: "Chorus mode",
        short: "chorus",
        help: "Choose dry, gentle motion or a stronger stereo sweep.",
        format: |v| ["off", "I", "II"][step(v, 2)].into(),
    },
    NativeParamSpec {
        name: "Pulse source",
        short: "source",
        help: "Choose manual pulse width or LFO modulation.",
        format: |v| ["man", "lfo"][step(v, 1)].into(),
    },
    NativeParamSpec {
        name: "Filter polarity",
        short: "polarity",
        help: "Choose whether the envelope opens or closes the filter.",
        format: |v| ["+", "−"][step(v, 1)].into(),
    },
];
// Range and switch positions follow the continuous controls.
// Percent values keep each patch legible as a front panel setting.
const fn patch(knobs: [u8; 21], switches: [u8; 8]) -> [f32; COUNT] {
    let mut p = [0.0; COUNT];
    let mut i = 0;
    while i < knobs.len() {
        p[i] = knobs[i] as f32 / 100.0;
        i += 1;
    }
    while i < COUNT {
        let scale = match i {
            RANGE => 2.0,
            CHORUS => 2.0,
            _ => 1.0,
        };
        p[i] = switches[i - RANGE] as f32 / scale;
        i += 1;
    }
    p
}
pub const PRESETS: &[NativePreset] = &[
    NativePreset {
        name: "Soft Brass",
        values: &patch(
            [
                49, 22, 6, 39, 31, 2, 33, 49, 22, 53, 4, 50, 94, 43, 66, 71, 53, 0, 9, 50, 56,
            ],
            [1, 0, 1, 1, 0, 1, 1, 0],
        ),
    },
    NativePreset {
        name: "Ice Keys",
        values: &patch(
            [
                54, 25, 4, 51, 14, 2, 33, 56, 36, 51, 4, 54, 74, 12, 72, 39, 60, 8, 7, 72, 48,
            ],
            [1, 1, 1, 0, 0, 1, 1, 0],
        ),
    },
    NativePreset {
        name: "Rubber Bass",
        values: &patch(
            [
                38, 5, 0, 65, 84, 0, 0, 36, 48, 68, 0, 35, 46, 3, 54, 21, 35, 0, 32, 40, 56,
            ],
            [0, 0, 1, 1, 1, 0, 0, 0],
        ),
    },
    NativePreset {
        name: "Velvet Dusk",
        values: &patch(
            [
                56, 35, 10, 63, 54, 4, 33, 48, 28, 47, 10, 48, 67, 61, 72, 66, 75, 25, 16, 61, 74,
            ],
            [1, 1, 1, 1, 0, 2, 1, 0],
        ),
    },
    NativePreset {
        name: "Silver Rain",
        values: &patch(
            [
                65, 28, 9, 54, 13, 28, 67, 63, 33, 38, 19, 63, 76, 31, 67, 49, 72, 20, 13, 69, 67,
            ],
            [2, 1, 1, 1, 0, 1, 1, 0],
        ),
    },
    NativePreset {
        name: "Slow Orbit",
        values: &patch(
            [
                23, 43, 13, 38, 51, 9, 33, 46, 51, 52, 29, 41, 79, 79, 71, 78, 89, 25, 13, 52, 84,
            ],
            [1, 1, 1, 1, 0, 2, 1, 0],
        ),
    },
    NativePreset {
        name: "Glass Bell",
        values: &patch(
            [
                78, 33, 4, 55, 5, 6, 33, 71, 56, 27, 6, 88, 98, 4, 84, 40, 76, 8, 38, 78, 60,
            ],
            [2, 1, 0, 0, 0, 1, 0, 0],
        ),
    },
    NativePreset {
        name: "Night Train",
        values: &patch(
            [
                60, 7, 7, 51, 60, 9, 0, 65, 40, 46, 13, 66, 72, 23, 55, 33, 45, 33, 28, 40, 48,
            ],
            [0, 1, 1, 1, 0, 2, 0, 1],
        ),
    },
];
pub const DEFAULT_VALUES: &[f32] = PRESETS[0].values;
