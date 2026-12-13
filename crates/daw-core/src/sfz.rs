// SPDX-License-Identifier: GPL-3.0-or-later
//! A bounded SFZ reader for Rusty's native multisampler.
//!
//! It understands the headers `<control>`, `<global>`, `<master>`, `<group>`
//! and `<region>`, `#define` and `#include`, and the opcodes listed in
//! [`SUPPORTED_OPCODES`]. Every other opcode is counted in
//! [`SfzInstrument::unsupported`] so the UI can say what a file uses that
//! Rusty ignores, instead of pretending to play it faithfully. Regions with
//! a condition Rusty cannot evaluate (for example a CC range other than the
//! sustain pedal) are kept but reported.

use std::collections::{BTreeMap, HashMap};

/// Opcodes the multisampler plays. Anything else is reported as unsupported.
pub const SUPPORTED_OPCODES: &[&str] = &[
    "sample",
    "default_path",
    "key",
    "lokey",
    "hikey",
    "pitch_keycenter",
    "lovel",
    "hivel",
    "xfin_lovel",
    "xfin_hivel",
    "xfout_lovel",
    "xfout_hivel",
    "tune",
    "pitch",
    "transpose",
    "volume",
    "gain",
    "amplitude",
    "pan",
    "amp_veltrack",
    "ampeg_attack",
    "ampeg_hold",
    "ampeg_decay",
    "ampeg_sustain",
    "ampeg_release",
    "ampeg_delay",
    "offset",
    "end",
    "loop_mode",
    "loopmode",
    "loop_start",
    "loopstart",
    "loop_end",
    "loopend",
    "trigger",
    "seq_length",
    "seq_position",
    "lorand",
    "hirand",
    "group",
    "polyphony_group",
    "off_by",
    "off_mode",
    "pitch_keytrack",
    "amp_random",
    "pitch_random",
    "rt_decay",
    "sw_last",
    "sw_lokey",
    "sw_hikey",
    "sw_default",
    "locc64",
    "hicc64",
    "polyphony",
    "octave_offset",
    "note_offset",
    // Names only; they do not change the sound.
    "sw_label",
    "group_label",
    "region_label",
    "master_label",
    "global_label",
    // Only matters when envelope times follow a controller, which Rusty's
    // envelopes never do, so the result is the same either way.
    "ampeg_dynamic",
    "bend_up",
    "bend_down",
    "lochan",
    "hichan",
    "on_locc64",
    "on_hicc64",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoopMode {
    /// Not given: loop if the file has loop points, else play through.
    #[default]
    Default,
    NoLoop,
    OneShot,
    Continuous,
    Sustain,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trigger {
    #[default]
    Attack,
    Release,
    /// Plays on note-on only when no other key is held (legato `first`).
    First,
    /// Plays on note-on only while another key is held.
    Legato,
}

/// One playable zone, with all inherited header values applied.
#[derive(Clone, Debug, PartialEq)]
pub struct SfzRegion {
    /// Sample path relative to the SFZ file's folder, with `/` separators.
    pub sample: String,
    pub lokey: u8,
    pub hikey: u8,
    pub pitch_keycenter: u8,
    pub lovel: u8,
    pub hivel: u8,
    pub xfin_lovel: u8,
    pub xfin_hivel: u8,
    pub xfout_lovel: u8,
    pub xfout_hivel: u8,
    /// Fine tune in cents.
    pub tune: f32,
    pub transpose: i32,
    /// Gain in dB.
    pub volume: f32,
    /// -100 (left) ..= 100 (right).
    pub pan: f32,
    /// Percent, 0..=100 (100 = full velocity-to-level response).
    pub amp_veltrack: f32,
    pub attack: f32,
    pub hold: f32,
    pub decay: f32,
    /// Percent, 0..=100.
    pub sustain: f32,
    pub release: f32,
    pub delay: f32,
    pub offset: u64,
    pub end: Option<u64>,
    pub loop_mode: LoopMode,
    pub loop_start: Option<u64>,
    pub loop_end: Option<u64>,
    pub trigger: Trigger,
    pub seq_length: u32,
    pub seq_position: u32,
    pub lorand: f32,
    pub hirand: f32,
    pub group: i64,
    pub off_by: Option<i64>,
    /// `fast` (true) or `normal` release when choked.
    pub off_fast: bool,
    /// Cents per key.
    pub pitch_keytrack: f32,
    pub amp_random: f32,
    pub pitch_random: f32,
    /// dB per second a release-trigger sample drops for each second the key was held.
    pub rt_decay: f32,
    /// The last keyswitch pressed must be this key.
    pub sw_last: Option<u8>,
    pub locc64: u8,
    pub hicc64: u8,
    /// MIDI channel range, 1..=16.
    /// Pitch-bend range in cents up and down (`bend_down` is negative).
    pub bend_up: f32,
    pub bend_down: f32,
    pub lochan: u8,
    pub hichan: u8,
    /// Region is triggered by the sustain pedal moving into this range
    /// (pedal noises), not by a key.
    pub on_cc64: Option<(u8, u8)>,
    /// `amp_velcurve_N` points (velocity, gain 0..=1); replaces
    /// `amp_veltrack` when present.
    pub velcurve: Vec<(u8, f32)>,
    /// Region uses a condition Rusty cannot evaluate; it plays as if the
    /// condition were met. Listed in `SfzInstrument::approximations`.
    pub approximate: bool,
}

impl Default for SfzRegion {
    fn default() -> Self {
        Self {
            sample: String::new(),
            lokey: 0,
            hikey: 127,
            pitch_keycenter: 60,
            lovel: 1,
            hivel: 127,
            xfin_lovel: 0,
            xfin_hivel: 0,
            xfout_lovel: 127,
            xfout_hivel: 127,
            tune: 0.0,
            transpose: 0,
            volume: 0.0,
            pan: 0.0,
            amp_veltrack: 100.0,
            attack: 0.0,
            hold: 0.0,
            decay: 0.0,
            sustain: 100.0,
            release: 0.001,
            delay: 0.0,
            offset: 0,
            end: None,
            loop_mode: LoopMode::Default,
            loop_start: None,
            loop_end: None,
            trigger: Trigger::Attack,
            seq_length: 1,
            seq_position: 1,
            lorand: 0.0,
            hirand: 1.0,
            group: 0,
            off_by: None,
            off_fast: true,
            pitch_keytrack: 100.0,
            amp_random: 0.0,
            pitch_random: 0.0,
            rt_decay: 0.0,
            sw_last: None,
            locc64: 0,
            hicc64: 127,
            bend_up: 200.0,
            bend_down: -200.0,
            lochan: 1,
            hichan: 16,
            on_cc64: None,
            velcurve: Vec::new(),
            approximate: false,
        }
    }
}

impl SfzRegion {
    /// Level for `vel` from the `amp_velcurve_N` points, if the region has any.
    /// Unset ends default to 0 at velocity 0 and 1 at velocity 127.
    pub fn velcurve_gain(&self, vel: u8) -> Option<f32> {
        let first = *self.velcurve.first()?;
        let last = *self.velcurve.last()?;
        // Implicit end points: (0, 0) and (127, 1), unless the SFZ sets them.
        let mut prev = if first.0 > 0 { (0_u8, 0.0_f32) } else { first };
        let points = self
            .velcurve
            .iter()
            .copied()
            .chain((last.0 < 127).then_some((127, 1.0)));
        for point in points {
            if vel <= point.0 {
                let span = point.0.saturating_sub(prev.0);
                let t = if span == 0 {
                    1.0
                } else {
                    f32::from(vel.saturating_sub(prev.0)) / f32::from(span)
                };
                return Some(prev.1 + (point.1 - prev.1) * t);
            }
            prev = point;
        }
        Some(prev.1)
    }

    /// Whether velocity `vel` (1..=127) selects this region, and its
    /// velocity-crossfade gain (equal power).
    pub fn velocity_gain(&self, vel: u8) -> Option<f32> {
        if vel < self.lovel || vel > self.hivel {
            return None;
        }
        let mut gain = 1.0_f32;
        if self.xfin_hivel > self.xfin_lovel && vel < self.xfin_hivel {
            let t = f32::from(vel.saturating_sub(self.xfin_lovel))
                / f32::from(self.xfin_hivel - self.xfin_lovel);
            gain *= (t.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2).sin();
        }
        if self.xfout_hivel > self.xfout_lovel && vel > self.xfout_lovel {
            let t =
                f32::from(vel - self.xfout_lovel) / f32::from(self.xfout_hivel - self.xfout_lovel);
            gain *= (t.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2).cos();
        }
        (gain > 1.0e-4).then_some(gain)
    }
}

/// A parsed SFZ file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SfzInstrument {
    pub regions: Vec<SfzRegion>,
    /// Unsupported opcode -> number of times it appears.
    pub unsupported: BTreeMap<String, usize>,
    /// Things that play differently from a full SFZ engine.
    pub approximations: Vec<String>,
    /// Keyswitch range and the switch active before any is pressed.
    pub sw_lokey: Option<u8>,
    pub sw_hikey: Option<u8>,
    pub sw_default: Option<u8>,
    /// Maximum simultaneous voices the file asks for.
    pub polyphony: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SfzError(pub String);

impl std::fmt::Display for SfzError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Parse an SFZ file. `include` loads `#include` files by their path
/// relative to the main file; return `None` for a missing one.
pub fn parse_sfz(
    text: &str,
    include: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<SfzInstrument, SfzError> {
    let mut defines = HashMap::new();
    let mut expanded = String::new();
    expand(text, include, &mut defines, &mut expanded, 0)?;
    Ok(parse_expanded(&expanded))
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("/*") {
            rest = after.find("*/").map_or("", |end| &after[end + 2..]);
            out.push(' ');
        } else if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |end| &rest[end..]);
        } else {
            let ch = rest.chars().next().unwrap_or(' ');
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

fn expand(
    text: &str,
    include: &mut dyn FnMut(&str) -> Option<String>,
    defines: &mut HashMap<String, String>,
    out: &mut String,
    depth: usize,
) -> Result<(), SfzError> {
    if depth > 16 {
        return Err(SfzError("#include nested too deeply".into()));
    }
    for line in strip_comments(text).lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#define") {
            let mut parts = rest.split_whitespace();
            if let (Some(name), Some(value)) = (parts.next(), parts.next()) {
                defines.insert(name.to_string(), value.to_string());
            }
            continue;
        }
        let line = substitute(line, defines);
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#include") {
            let name = rest.trim().trim_matches('"');
            if let Some(body) = include(name) {
                expand(&body, include, defines, out, depth + 1)?;
            }
            continue;
        }
        out.push_str(&line);
        out.push('\n');
    }
    Ok(())
}

fn substitute(line: &str, defines: &HashMap<String, String>) -> String {
    if !line.contains('$') {
        return line.to_string();
    }
    let mut names: Vec<&String> = defines.keys().collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    let mut out = line.to_string();
    for name in names {
        out = out.replace(name.as_str(), &defines[name]);
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Control,
    Global,
    Master,
    Group,
    Region,
}

/// Split one line into `<header>` tokens and `opcode=value` pairs. A value
/// runs to the next opcode, so sample paths may contain spaces.
fn tokens(line: &str) -> Vec<(Option<&str>, &str, &str)> {
    let mut out = Vec::new();
    let mut rest = line;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if rest.starts_with('<') {
            let Some(end) = rest.find('>') else { break };
            out.push((Some(&rest[1..end]), "", ""));
            rest = &rest[end + 1..];
            continue;
        }
        let Some(eq) = rest.find('=') else { break };
        let name = rest[..eq].trim();
        let after = &rest[eq + 1..];
        // The value ends where the next `name=` or `<header>` begins.
        let mut end = after.len();
        let bytes = after.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'<' {
                end = i;
                break;
            }
            if bytes[i].is_ascii_whitespace() {
                let start = i + 1;
                let mut j = start;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                if j > start && j < bytes.len() && bytes[j] == b'=' {
                    end = i;
                    break;
                }
            }
            i += 1;
        }
        out.push((None, name, after[..end].trim()));
        rest = &after[end..];
    }
    out
}

/// MIDI note from a number or a name like `c4`, `f#3`, `eb2` (c4 = 60).
pub fn parse_note(value: &str) -> Option<u8> {
    let value = value.trim();
    if let Ok(number) = value.parse::<i32>() {
        return u8::try_from(number).ok().filter(|n| *n <= 127);
    }
    let lower = value.to_ascii_lowercase();
    let mut chars = lower.chars();
    let base = match chars.next()? {
        'c' => 0,
        'd' => 2,
        'e' => 4,
        'f' => 5,
        'g' => 7,
        'a' => 9,
        'b' => 11,
        _ => return None,
    };
    let rest: String = chars.collect();
    let (shift, octave) = if let Some(o) = rest.strip_prefix('#') {
        (1, o)
    } else if let Some(o) = rest.strip_prefix('b').filter(|o| !o.is_empty()) {
        (-1, o)
    } else {
        (0, rest.as_str())
    };
    let octave: i32 = octave.parse().ok()?;
    u8::try_from((octave + 1) * 12 + base + shift)
        .ok()
        .filter(|n| *n <= 127)
}

fn parse_expanded(text: &str) -> SfzInstrument {
    let mut inst = SfzInstrument::default();
    let mut default_path = String::new();
    let mut octave_offset = 0_i32;
    let mut note_offset = 0_i32;
    let mut levels: [Vec<(String, String)>; 4] = Default::default();
    let mut current = Level::Control;
    let mut region: Option<Vec<(String, String)>> = None;
    let mut used_opcodes: HashMap<String, usize> = HashMap::new();

    let finish = |region: Option<Vec<(String, String)>>,
                  levels: &[Vec<(String, String)>; 4],
                  default_path: &str,
                  offsets: (i32, i32),
                  inst: &mut SfzInstrument| {
        let Some(own) = region else { return };
        let mut r = SfzRegion::default();
        let mut key_set = false;
        let mut center_set = false;
        let all = levels.iter().flatten().chain(own.iter());
        for (name, value) in all {
            apply(&mut r, name, value, &mut key_set, &mut center_set, offsets);
        }
        if r.sample.is_empty() || r.sample.starts_with('*') {
            return; // generators (*sine, *noise) are not supported
        }
        if !key_set && !center_set {
            r.pitch_keycenter = 60;
        }
        let joined = format!("{default_path}{}", r.sample).replace('\\', "/");
        r.sample = joined;
        // A reversed range can never match a key or velocity, so the region
        // would silently never play. Drop it and say so instead.
        if r.lokey > r.hikey || r.lovel > r.hivel {
            inst.approximations.push(format!(
                "{}: invalid zone range key {}-{}, velocity {}-{}; region skipped",
                r.sample, r.lokey, r.hikey, r.lovel, r.hivel
            ));
            return;
        }
        inst.regions.push(r);
    };

    for line in text.lines() {
        for (header, name, value) in tokens(line) {
            if let Some(header) = header {
                if current == Level::Region {
                    finish(
                        region.take(),
                        &levels,
                        &default_path,
                        (octave_offset, note_offset),
                        &mut inst,
                    );
                }
                current = match header.trim() {
                    "control" => Level::Control,
                    "global" => Level::Global,
                    "master" => Level::Master,
                    "group" => Level::Group,
                    "region" => Level::Region,
                    other => {
                        *inst.unsupported.entry(format!("<{other}>")).or_default() += 1;
                        Level::Control
                    }
                };
                match current {
                    Level::Global => {
                        for level in &mut levels[1..] {
                            level.clear();
                        }
                    }
                    Level::Master => {
                        levels[2].clear();
                        levels[3].clear();
                    }
                    Level::Group => levels[3].clear(),
                    Level::Region => region = Some(Vec::new()),
                    Level::Control => {}
                }
                continue;
            }
            *used_opcodes.entry(name.to_string()).or_default() += 1;
            match current {
                Level::Control => match name {
                    "default_path" => default_path = value.replace('\\', "/"),
                    "octave_offset" => octave_offset = value.parse().unwrap_or(0),
                    "note_offset" => note_offset = value.parse().unwrap_or(0),
                    "sw_lokey" | "sw_hikey" | "sw_default" | "polyphony" => {
                        whole_file(&mut inst, name, value);
                    }
                    // Knob names for a host UI; no effect on sound.
                    other if other.starts_with("label_cc") => {}
                    other if other.starts_with("set_cc") => {
                        *inst.unsupported.entry(other.to_string()).or_default() += 1;
                    }
                    other => {
                        if !SUPPORTED_OPCODES.contains(&other) {
                            *inst.unsupported.entry(other.to_string()).or_default() += 1;
                        }
                    }
                },
                Level::Global | Level::Master | Level::Group
                    if matches!(name, "sw_lokey" | "sw_hikey" | "sw_default" | "polyphony") =>
                {
                    // Instrument-wide even when written in a header that a
                    // later header of the same kind replaces.
                    whole_file(&mut inst, name, value);
                }
                Level::Global => levels[1].push((name.into(), value.into())),
                Level::Master => levels[2].push((name.into(), value.into())),
                Level::Group => levels[3].push((name.into(), value.into())),
                Level::Region => {
                    if let Some(region) = region.as_mut() {
                        region.push((name.into(), value.into()));
                    }
                }
            }
        }
    }
    if current == Level::Region {
        finish(
            region.take(),
            &levels,
            &default_path,
            (octave_offset, note_offset),
            &mut inst,
        );
    }
    for (name, count) in used_opcodes {
        let known = SUPPORTED_OPCODES.contains(&name.as_str())
            || name.starts_with("amp_velcurve_")
            || name.starts_with("label_cc");
        if !known && !inst.unsupported.contains_key(&name) {
            inst.unsupported.insert(name, count);
        }
    }
    if inst.regions.iter().any(|r| r.approximate) {
        inst.approximations
            .push("Some regions depend on MIDI controllers other than the sustain pedal; they play as if the controller were at its default.".into());
    }
    inst
}

fn whole_file(inst: &mut SfzInstrument, name: &str, value: &str) {
    match name {
        "sw_lokey" => {
            if let Some(n) = parse_note(value) {
                inst.sw_lokey = Some(inst.sw_lokey.map_or(n, |old| old.min(n)));
            }
        }
        "sw_hikey" => {
            if let Some(n) = parse_note(value) {
                inst.sw_hikey = Some(inst.sw_hikey.map_or(n, |old| old.max(n)));
            }
        }
        "sw_default" => {
            if inst.sw_default.is_none() {
                inst.sw_default = parse_note(value);
            }
        }
        "polyphony" => inst.polyphony = value.parse().ok(),
        _ => {}
    }
}

fn apply(
    r: &mut SfzRegion,
    name: &str,
    value: &str,
    key_set: &mut bool,
    center_set: &mut bool,
    (octave_offset, note_offset): (i32, i32),
) {
    let f = || value.parse::<f32>().unwrap_or(0.0);
    let note = |value: &str| {
        parse_note(value)
            .map(|n| (i32::from(n) + octave_offset * 12 + note_offset).clamp(0, 127) as u8)
    };
    let vel = || value.parse::<i32>().unwrap_or(0).clamp(0, 127) as u8;
    match name {
        "sample" => r.sample = value.to_string(),
        "key" => {
            if let Some(n) = note(value) {
                r.lokey = n;
                r.hikey = n;
                if !*center_set {
                    r.pitch_keycenter = n;
                }
                *key_set = true;
            }
        }
        "lokey" => r.lokey = note(value).unwrap_or(r.lokey),
        "hikey" => r.hikey = note(value).unwrap_or(r.hikey),
        "pitch_keycenter" => {
            if let Some(n) = note(value) {
                r.pitch_keycenter = n;
                *center_set = true;
            }
        }
        "lovel" => r.lovel = vel(),
        "hivel" => r.hivel = vel(),
        "xfin_lovel" => r.xfin_lovel = vel(),
        "xfin_hivel" => r.xfin_hivel = vel(),
        "xfout_lovel" => r.xfout_lovel = vel(),
        "xfout_hivel" => r.xfout_hivel = vel(),
        "tune" | "pitch" => r.tune = f(),
        "transpose" => r.transpose = value.parse().unwrap_or(0),
        "volume" | "gain" => r.volume = f(),
        "amplitude" => r.volume = 20.0 * (f().max(0.0001) / 100.0).log10(),
        "pan" => r.pan = f().clamp(-100.0, 100.0),
        "amp_veltrack" => r.amp_veltrack = f().clamp(-100.0, 100.0),
        "ampeg_attack" => r.attack = f().max(0.0),
        "ampeg_hold" => r.hold = f().max(0.0),
        "ampeg_decay" => r.decay = f().max(0.0),
        "ampeg_sustain" => r.sustain = f().clamp(0.0, 100.0),
        "ampeg_release" => r.release = f().max(0.0),
        "ampeg_delay" => r.delay = f().max(0.0),
        "offset" => r.offset = value.parse().unwrap_or(0),
        "end" => r.end = value.parse().ok(),
        "loop_mode" | "loopmode" => {
            r.loop_mode = match value {
                "no_loop" => LoopMode::NoLoop,
                "one_shot" => LoopMode::OneShot,
                "loop_continuous" => LoopMode::Continuous,
                "loop_sustain" => LoopMode::Sustain,
                _ => LoopMode::Default,
            }
        }
        "loop_start" | "loopstart" => r.loop_start = value.parse().ok(),
        "loop_end" | "loopend" => r.loop_end = value.parse().ok(),
        "trigger" => {
            r.trigger = match value {
                "release" | "release_key" => Trigger::Release,
                "first" => Trigger::First,
                "legato" => Trigger::Legato,
                _ => Trigger::Attack,
            }
        }
        "seq_length" => r.seq_length = value.parse().unwrap_or(1).max(1),
        "seq_position" => r.seq_position = value.parse().unwrap_or(1).max(1),
        "lorand" => r.lorand = f(),
        "hirand" => r.hirand = f(),
        "group" | "polyphony_group" => r.group = value.parse().unwrap_or(0),
        "off_by" => r.off_by = value.parse().ok(),
        "off_mode" => r.off_fast = value != "normal",
        "pitch_keytrack" => r.pitch_keytrack = f(),
        "amp_random" => r.amp_random = f().max(0.0),
        "pitch_random" => r.pitch_random = f().max(0.0),
        "rt_decay" => r.rt_decay = f().max(0.0),
        "sw_last" => r.sw_last = note(value),
        "bend_up" => r.bend_up = f(),
        "bend_down" => r.bend_down = f(),
        "lochan" => r.lochan = vel().clamp(1, 16),
        "hichan" => r.hichan = vel().clamp(1, 16),
        "on_locc64" => r.on_cc64 = Some((vel(), r.on_cc64.map_or(127, |c| c.1))),
        "on_hicc64" => r.on_cc64 = Some((r.on_cc64.map_or(0, |c| c.0), vel())),
        "locc64" => r.locc64 = vel(),
        "hicc64" => r.hicc64 = vel(),
        "sw_lokey" | "sw_hikey" | "sw_default" | "polyphony" => {}
        other if other.starts_with("amp_velcurve_") => {
            if let Ok(v) = other["amp_velcurve_".len()..].parse::<u8>() {
                r.velcurve.retain(|p| p.0 != v);
                r.velcurve.push((v.min(127), f().clamp(0.0, 1.0)));
                r.velcurve.sort_by_key(|p| p.0);
            }
        }
        // Other opcodes are counted as unsupported in parse_expanded. A CC
        // condition Rusty cannot evaluate marks the region as approximate.
        other => {
            if other.starts_with("locc") || other.starts_with("hicc") {
                r.approximate = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> SfzInstrument {
        parse_sfz(text, &mut |_| None).unwrap()
    }

    #[test]
    fn notes_parse_by_number_and_name() {
        assert_eq!(parse_note("60"), Some(60));
        assert_eq!(parse_note("c4"), Some(60));
        assert_eq!(parse_note("C#4"), Some(61));
        assert_eq!(parse_note("eb2"), Some(39));
        assert_eq!(parse_note("a0"), Some(21));
        assert_eq!(parse_note("c-1"), Some(0));
        assert_eq!(parse_note("x"), None);
        assert_eq!(parse_note("200"), None);
    }

    #[test]
    fn headers_inherit_and_regions_override() {
        let inst = parse(
            "<control> default_path=samples/ // comment\n\
             <global> ampeg_release=0.8 amp_veltrack=0\n\
             <group> lovel=1 hivel=63 xfout_lovel=48 xfout_hivel=63\n\
             <region> key=60 sample=Piano C4 soft.wav\n\
             <region> lokey=61 hikey=62 pitch_keycenter=d4 sample=d.wav tune=-5 /* x */ volume=-3\n\
             <group> lovel=64 trigger=release\n<region> key=c4 sample=rel.wav",
        );
        assert_eq!(inst.regions.len(), 3);
        let a = &inst.regions[0];
        assert_eq!(a.sample, "samples/Piano C4 soft.wav");
        assert_eq!((a.lokey, a.hikey, a.pitch_keycenter), (60, 60, 60));
        assert_eq!((a.lovel, a.hivel), (1, 63));
        assert_eq!(a.release, 0.8);
        assert_eq!(a.amp_veltrack, 0.0);
        let b = &inst.regions[1];
        assert_eq!((b.lokey, b.hikey, b.pitch_keycenter), (61, 62, 62));
        assert_eq!((b.tune, b.volume), (-5.0, -3.0));
        let c = &inst.regions[2];
        assert_eq!((c.lovel, c.hivel, c.trigger), (64, 127, Trigger::Release));
        assert_eq!(c.xfout_lovel, 127, "group values reset at a new <group>");
        assert!(inst.unsupported.is_empty(), "{:?}", inst.unsupported);
    }

    #[test]
    fn velocity_crossfades_are_equal_power() {
        let inst = parse("<region> sample=a.wav lovel=1 hivel=63 xfout_lovel=48 xfout_hivel=63");
        let r = &inst.regions[0];
        assert_eq!(r.velocity_gain(30), Some(1.0));
        let mid = r.velocity_gain(55).unwrap();
        assert!(mid > 0.5 && mid < 0.9, "{mid}");
        assert_eq!(r.velocity_gain(64), None);
    }

    #[test]
    fn defines_includes_and_unsupported_opcodes() {
        let mut files =
            |name: &str| (name == "inc.sfz").then(|| "<region> sample=$S cutoff=500".to_string());
        let inst = parse_sfz(
            "#define $S kick.wav\n#include \"inc.sfz\"\n<region> sample=*sine",
            &mut files,
        )
        .unwrap();
        assert_eq!(inst.regions.len(), 1, "generator regions are skipped");
        assert_eq!(inst.regions[0].sample, "kick.wav");
        assert_eq!(inst.unsupported.get("cutoff"), Some(&1));
    }

    #[test]
    fn keyswitch_default_in_an_earlier_group_is_kept() {
        let inst = parse(
            "<control> label_cc7=Vol <group> sw_lokey=c2 sw_hikey=d#2 sw_default=c2 sw_last=c2 \
             <region> sample=a.wav <group> sw_last=d2 <region> sample=b.wav",
        );
        assert_eq!(inst.sw_default, Some(36));
        assert_eq!((inst.sw_lokey, inst.sw_hikey), (Some(36), Some(39)));
        assert!(inst.unsupported.is_empty(), "{:?}", inst.unsupported);
    }

    #[test]
    fn velocity_curves_channels_and_pedal_triggers() {
        let inst = parse(
            "<master> lochan=2 hichan=2 <group> lovel=1 hivel=48 amp_velcurve_1=0.708 amp_velcurve_48=1 \
             <region> sample=a.wav <region> sample=p.wav on_locc64=64 on_hicc64=127",
        );
        let r = &inst.regions[0];
        assert_eq!((r.lochan, r.hichan), (2, 2));
        assert!((r.velcurve_gain(1).unwrap() - 0.708).abs() < 1e-6);
        assert!((r.velcurve_gain(48).unwrap() - 1.0).abs() < 1e-6);
        assert!(r.velcurve_gain(24).unwrap() > 0.708);
        assert_eq!(inst.regions[1].on_cc64, Some((64, 127)));
        assert!(inst.unsupported.is_empty(), "{:?}", inst.unsupported);
    }

    #[test]
    fn round_robin_choke_and_loops() {
        let inst = parse(
            "<region> sample=h1.wav seq_length=2 seq_position=2 group=1 off_by=2 \
             loop_mode=loop_continuous loop_start=100 loop_end=900 offset=10 end=1000",
        );
        let r = &inst.regions[0];
        assert_eq!((r.seq_length, r.seq_position), (2, 2));
        assert_eq!((r.group, r.off_by), (1, Some(2)));
        assert_eq!(r.loop_mode, LoopMode::Continuous);
        assert_eq!(
            (r.loop_start, r.loop_end, r.offset, r.end),
            (Some(100), Some(900), 10, Some(1000))
        );
    }
}
