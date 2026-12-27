// SPDX-License-Identifier: GPL-3.0-or-later
//! LDR-3. Parameter indices are persisted automation addresses. Append only.
//! Keep physical conversion shared between the engine and the readouts.
pub use super::ladder_presets::PRESETS;
use super::{NativePage, NativeParamSpec, fmt_percent};

pub fn choice(v: f32, last: usize) -> usize {
    (v.clamp(0., 1.) * last as f32).round() as usize
}
pub fn cutoff(v: f32) -> f32 {
    20. * 1000_f32.powf(v)
}
pub fn contour(v: f32) -> f32 {
    96. * v - 48.
}
pub fn seconds(v: f32) -> f32 {
    8. * v * v
}
pub fn lfo_rate(v: f32) -> f32 {
    20. * v * v
}
pub fn arp_rate(v: f32) -> f32 {
    0.25 + 29.75 * v
}
pub fn chorus_rate(v: f32) -> f32 {
    0.05 + 11.95 * v
}
pub fn delay(v: f32) -> f32 {
    0.02 + 1.18 * v
}
fn wave(v: f32) -> String {
    ["sine", "saw", "square", "triangle"][choice(v, 3)].into()
}
fn octave(v: f32) -> String {
    format!("{:+} oct", choice(v, 4) as i32 - 2)
}
fn semitone(v: f32) -> String {
    format!("{:+} st", choice(v, 24) as i32 - 12)
}
fn cents(v: f32) -> String {
    format!("{:+.1} ct", 100. * v - 50.)
}
fn duration(v: f32) -> String {
    if v < 1. {
        format!("{:.0} ms", v * 1000.)
    } else {
        format!("{v:.2} s")
    }
}
fn time(v: f32) -> String {
    duration(seconds(v))
}
fn switch(v: f32) -> String {
    ["off", "on"][choice(v, 1)].into()
}
const fn spec(
    name: &'static str,
    short: &'static str,
    help: &'static str,
    format: fn(f32) -> String,
) -> NativeParamSpec {
    NativeParamSpec {
        name,
        short,
        help,
        format,
    }
}
pub const SPECS: &[NativeParamSpec] = &[
    spec(
        "Cutoff",
        "cutoff",
        "Slide the ladder to let more or fewer high frequencies through.",
        |v| {
            let f = cutoff(v);
            if f < 1000. {
                format!("{f:.0} Hz")
            } else {
                format!("{:.2} kHz", f / 1000.)
            }
        },
    ),
    spec(
        "Resonance",
        "peak",
        "Lift the peak around the cutoff.",
        fmt_percent,
    ),
    spec(
        "Contour",
        "contour",
        "Sweep the cutoff up or down with the filter envelope.",
        |v| format!("{:+.1} st", contour(v)),
    ),
    spec(
        "Key tracking",
        "tracking",
        "Change the filter sweep depth with the pitch of each key.",
        fmt_percent,
    ),
    spec(
        "Oscillator 1 wave",
        "wave",
        "Pick the shape of oscillator 1.",
        wave,
    ),
    spec(
        "Oscillator 1 octave",
        "octave",
        "Move oscillator 1 up or down by octaves.",
        octave,
    ),
    spec(
        "Oscillator 1 semitones",
        "pitch",
        "Tune oscillator 1 in semitones.",
        semitone,
    ),
    spec(
        "Oscillator 1 detune",
        "detune",
        "Fine tune oscillator 1 in cents.",
        cents,
    ),
    spec(
        "Oscillator 2 wave",
        "wave",
        "Pick the shape of oscillator 2.",
        wave,
    ),
    spec(
        "Oscillator 2 octave",
        "octave",
        "Move oscillator 2 up or down by octaves.",
        octave,
    ),
    spec(
        "Oscillator 2 semitones",
        "pitch",
        "Tune oscillator 2 in semitones.",
        semitone,
    ),
    spec(
        "Oscillator 2 detune",
        "detune",
        "Fine tune oscillator 2 in cents.",
        cents,
    ),
    spec(
        "Oscillator 3 wave",
        "wave",
        "Pick the shape of oscillator 3.",
        wave,
    ),
    spec(
        "Oscillator 3 octave",
        "octave",
        "Move oscillator 3 up or down by octaves.",
        octave,
    ),
    spec(
        "Oscillator 3 semitones",
        "pitch",
        "Tune oscillator 3 in semitones.",
        semitone,
    ),
    spec(
        "Oscillator 3 detune",
        "detune",
        "Fine tune oscillator 3 in cents.",
        cents,
    ),
    spec(
        "Oscillator 1 level",
        "osc 1",
        "Set the first oscillator level.",
        fmt_percent,
    ),
    spec(
        "Oscillator 2 level",
        "osc 2",
        "Set the second oscillator level.",
        fmt_percent,
    ),
    spec(
        "Oscillator 3 level",
        "osc 3",
        "Set the third oscillator level.",
        fmt_percent,
    ),
    spec(
        "Noise level",
        "noise",
        "Mix noise with the oscillators.",
        fmt_percent,
    ),
    spec(
        "Noise colour",
        "colour",
        "Choose white or pink noise.",
        |v| ["white", "pink"][choice(v, 1)].into(),
    ),
    spec(
        "Patch level",
        "level",
        "Set the level before the chorus and delay.",
        fmt_percent,
    ),
    spec(
        "Glide mode",
        "glide",
        "Slide between all notes or just overlapping ones.",
        |v| ["off", "always", "legato"][choice(v, 2)].into(),
    ),
    spec(
        "Glide time",
        "time",
        "Set how slowly pitch slides to a new note.",
        |v| duration(v * v),
    ),
    spec(
        "Amp attack",
        "attack",
        "Set how quickly a note reaches full volume.",
        time,
    ),
    spec(
        "Amp decay",
        "decay",
        "Set how long volume takes to settle.",
        time,
    ),
    spec(
        "Amp sustain",
        "sustain",
        "Set the volume of a held note.",
        fmt_percent,
    ),
    spec(
        "Amp release",
        "release",
        "Set how slowly volume fades after key up.",
        time,
    ),
    spec(
        "Filter attack",
        "attack",
        "Set how quickly the filter reaches its peak.",
        time,
    ),
    spec(
        "Filter decay",
        "decay",
        "Set how long the filter takes to settle.",
        time,
    ),
    spec(
        "Filter sustain",
        "sustain",
        "Set the filter envelope level for a held note.",
        fmt_percent,
    ),
    spec(
        "Filter release",
        "release",
        "Set how slowly the sweep fades after key up.",
        time,
    ),
    spec("LFO shape", "wave", "Pick the modulation wave shape.", wave),
    spec(
        "LFO rate",
        "rate",
        "Set modulation cycles per second.",
        |v| format!("{:.2} Hz", lfo_rate(v)),
    ),
    spec(
        "LFO depth",
        "depth",
        "Set the strength of the modulation.",
        fmt_percent,
    ),
    spec(
        "LFO destination",
        "target",
        "Route the modulation to one destination.",
        |v| ["filter", "pitch", "amp"][choice(v, 2)].into(),
    ),
    spec(
        "LFO key sync",
        "sync",
        "Restart the modulation wave on each note.",
        switch,
    ),
    spec(
        "Arpeggiator mode",
        "order",
        "Turn the arpeggiator off or choose the note order.",
        |v| ["off", "up", "down", "up/down", "random"][choice(v, 4)].into(),
    ),
    spec(
        "Arpeggiator octaves",
        "octaves",
        "Repeat the pattern in higher octaves.",
        |v| format!("{} oct", 1 + choice(v, 3)),
    ),
    spec(
        "Arpeggiator rate",
        "rate",
        "Set arpeggio steps per second.",
        |v| format!("{:.2} Hz", arp_rate(v)),
    ),
    spec(
        "Arpeggiator gate",
        "gate",
        "Set the sounding fraction of a step.",
        fmt_percent,
    ),
    spec(
        "Arpeggiator hold",
        "hold",
        "Latch a chord until the next chord or stop.",
        switch,
    ),
    spec("Chorus rate", "speed", "Set the chorus sweep rate.", |v| {
        format!("{:.2} Hz", chorus_rate(v))
    }),
    spec(
        "Chorus depth",
        "chorus",
        "Raise the chorus sweep and mix together.",
        fmt_percent,
    ),
    spec("Delay time", "echo", "Set the time between repeats.", |v| {
        duration(delay(v))
    }),
    spec(
        "Delay feedback",
        "feedback",
        "Raise the repeat level and feedback together.",
        |v| fmt_percent(v * 0.92),
    ),
];
const fn page(label: &'static str, params: &'static [usize]) -> NativePage {
    NativePage { label, params }
}
pub const PAGES: &[NativePage] = &[
    page("filter", &[0, 1, 2, 3]),
    page("sweep", &[28, 29, 30, 31]),
    page("osc 1", &[4, 5, 6, 7]),
    page("osc 2", &[8, 9, 10, 11]),
    page("osc 3", &[12, 13, 14, 15]),
    page("mix", &[16, 17, 18, 19]),
    page("output", &[20, 21]),
    page("amp", &[24, 25, 26, 27]),
    page("mod", &[32, 33, 34, 35]),
    page("glide", &[22, 23, 36]),
    page("arp", &[37, 38, 41]),
    page("timing", &[39, 40]),
    page("fx", &[42, 43, 44, 45]),
];

/// Conservative -80 dB duration for LDR-3 releases and feedback repeats.
/// The export compiler also uses this for automation and rack mappings.
pub fn tail_seconds(v: &[f32]) -> f32 {
    let get = |i: usize| {
        v.get(i)
            .copied()
            .filter(|x| x.is_finite())
            .unwrap_or(PRESETS[0].values[i])
            .clamp(0., 1.)
    };
    let amp = seconds(get(27)).max(0.001) * 9.211;
    let feedback = get(45) * 0.92;
    let echo = if feedback > 0. {
        delay(get(44)) * (-9.211 / feedback.ln()).ceil()
    } else {
        0.
    };
    let chorus = if get(43) > 0. { 0.018 } else { 0. };
    amp + echo + chorus
}
