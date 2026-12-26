// SPDX-License-Identifier: GPL-3.0-or-later
//! A bounded SFZ reader for Rusty's native multisampler.
//!
//! It understands the headers `<control>`, `<global>`, `<master>`, `<group>`
//! and `<region>`, `#define` and `#include`, and the opcodes listed in
//! [`SUPPORTED_OPCODES`] plus the numbered families [`is_supported_opcode`]
//! accepts (`loccN`/`hiccN` conditions, `set_ccN`/`set_hdccN` defaults and the
//! `_onccN`/`_curveccN` modulation of [`CcTarget`]). Every other opcode is counted
//! in [`SfzInstrument::unsupported`] so the UI can say what a file uses that
//! Rusty ignores, instead of pretending to play it faithfully.

use std::collections::{BTreeMap, HashMap};

/// Bounds for SFZ expansion supplied by `#include` callbacks.
const MAX_SFZ_EXPANSION_BYTES: usize = 8 * 1024 * 1024;
const MAX_SFZ_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_SFZ_INCLUDES: usize = 2_048;
const MAX_SFZ_DEFINES: usize = 16_384;
const MAX_SFZ_DEFINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SFZ_TOKENS: usize = 262_144;
/// Real keyswitched instruments reach 8,448 regions; this leaves about 20%
/// headroom. It stays tight because the multisampler scans every zone of a key
/// on the audio thread at note-on, and indexes each zone under up to 128 keys.
const MAX_SFZ_REGIONS: usize = 10_240;
const MAX_SFZ_RETAINED_SAMPLE_BYTES: usize = 4 * 1024 * 1024;
/// Messages about zones that can never play. The rest are only counted.
const MAX_SFZ_ZONE_MESSAGES: usize = 1_000;
const MAX_SFZ_MESSAGE_SAMPLE_BYTES: usize = 160;
const MAX_SFZ_WORK_UNITS: usize = 64 * 1024 * 1024;

struct ExpansionBudget {
    includes: usize,
    input_bytes: usize,
    define_count: usize,
    define_bytes: usize,
    tokens: usize,
    regions: usize,
    retained_sample_bytes: usize,
    unnamed_zones: usize,
    work: usize,
}

impl ExpansionBudget {
    fn new(input_bytes: usize) -> Result<Self, SfzError> {
        if input_bytes > MAX_SFZ_EXPANSION_BYTES {
            return Err(SfzError(format!(
                "SFZ input exceeds {MAX_SFZ_EXPANSION_BYTES} byte limit"
            )));
        }
        Ok(Self {
            includes: 0,
            input_bytes,
            define_count: 0,
            define_bytes: 0,
            tokens: 0,
            regions: 0,
            retained_sample_bytes: 0,
            unnamed_zones: 0,
            work: 0,
        })
    }

    fn check_cancel(&self, cancelled: &dyn Fn() -> bool) -> Result<(), SfzError> {
        if cancelled() {
            Err(SfzError("SFZ parsing cancelled".into()))
        } else {
            Ok(())
        }
    }

    fn charge_input(&mut self, bytes: usize) -> Result<(), SfzError> {
        self.input_bytes = self.input_bytes.saturating_add(bytes);
        if self.input_bytes > MAX_SFZ_INPUT_BYTES {
            return Err(SfzError(format!(
                "SFZ cumulative input exceeds {MAX_SFZ_INPUT_BYTES} byte limit"
            )));
        }
        Ok(())
    }

    fn charge_work(&mut self, units: usize) -> Result<(), SfzError> {
        self.work = self.work.saturating_add(units);
        if self.work > MAX_SFZ_WORK_UNITS {
            return Err(SfzError(format!(
                "SFZ parsing work exceeds {MAX_SFZ_WORK_UNITS} unit limit"
            )));
        }
        Ok(())
    }
}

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
    "global_volume",
    "master_volume",
    "group_volume",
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
    // Only matters when envelope times follow a controller. Release is the one
    // that does, and it is read when a note starts; the load notes say so.
    "ampeg_dynamic",
    "bend_up",
    "bend_down",
    "lochan",
    "hichan",
    "on_locc64",
    "on_hicc64",
];

/// The controller number of a numbered opcode family like `locc74`, when the
/// suffix is a valid MIDI controller number.
fn cc_opcode(name: &str, family: &str) -> Option<u8> {
    name.strip_prefix(family)?
        .parse::<u8>()
        .ok()
        .filter(|number| *number < 128)
}

/// Whether Rusty plays `name`: an exact entry in [`SUPPORTED_OPCODES`] or a
/// numbered family it implements (`loccN`, `hiccN`, `set_ccN`, `set_hdccN`,
/// `amp_velcurve_N`, `label_ccN` and the `_onccN`/`_curveccN` pairs of
/// [`CcTarget`]).
/// `tools/content/rusty_catalogue.py` mirrors the families for its static scan.
pub fn is_supported_opcode(name: &str) -> bool {
    SUPPORTED_OPCODES.contains(&name)
        || name.starts_with("amp_velcurve_")
        || name.starts_with("label_cc")
        || ["locc", "hicc", "set_cc", "set_hdcc"]
            .iter()
            .any(|family| cc_opcode(name, family).is_some())
        || cc_modulation(name).is_some()
}

/// What a controller can change while an instrument plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CcTarget {
    Amplitude,
    Pan,
    VelTrack,
    Release,
}

impl CcTarget {
    const ALL: [Self; 4] = [Self::Amplitude, Self::Pan, Self::VelTrack, Self::Release];
}

/// One `_onccN` amount with the curve its `_curveccN` names.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CcSource {
    pub cc: u8,
    /// Percent, or seconds for a release time.
    pub amount: f32,
    /// A built-in curve, 0 (a straight line) to 6.
    pub curve: u8,
}

impl CcSource {
    /// How far the controller at `value` is along its curve: 0..=1, or -1..=1
    /// for the bipolar curves. Runs on the audio thread.
    pub fn level(&self, value: u8) -> f32 {
        let x = f32::from(value) / 127.0;
        match self.curve {
            1 => 2.0 * x - 1.0,
            2 => 1.0 - x,
            3 => 1.0 - 2.0 * x,
            4 => x * x,
            5 => x.sqrt(),
            6 => (1.0 - x).sqrt(),
            _ => x,
        }
    }
}

/// Curves 0 to 6 are built into the format. A file can define more with
/// `<curve>`; Rusty reports those and uses a straight line.
const LAST_BUILT_IN_CURVE: u8 = 6;

/// Split a modulation opcode into its target, whether it names the curve
/// (`_curveccN`) rather than the amount (`_onccN`), and the controller.
fn cc_modulation(name: &str) -> Option<(CcTarget, bool, u8)> {
    [
        ("amplitude_", CcTarget::Amplitude),
        ("pan_", CcTarget::Pan),
        ("amp_veltrack_", CcTarget::VelTrack),
        ("ampeg_release_", CcTarget::Release),
    ]
    .iter()
    .find_map(|&(prefix, target)| {
        let rest = name.strip_prefix(prefix)?;
        cc_opcode(rest, "oncc")
            .map(|cc| (target, false, cc))
            .or_else(|| cc_opcode(rest, "curvecc").map(|cc| (target, true, cc)))
    })
}

/// A controller's value before any MIDI arrives, when the file sets none:
/// volume and expression full, pan centred, the rest 0.
pub fn conventional_cc(controller: u8) -> u8 {
    match controller {
        7 | 11 => 127,
        10 => 64,
        _ => 0,
    }
}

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
    /// `loccN`/`hiccN` MIDI conditions: (controller, low, high). The region
    /// plays only while every controller is inside its range.
    pub cc_conditions: Vec<(u8, u8, u8)>,
    /// `amplitude_onccN`, in percent. Each one scales the zone gain by
    /// `level * percent / 100`, like sfizz's
    /// multiplicative amplitude target; a controller at 0 silences it.
    /// Amounts above 100 (for example 200 for a doubled layer) are kept.
    pub amplitude_oncc: Vec<CcSource>,
    /// `pan_onccN`, in percent. Added to `pan`, then the final pan
    /// is clamped to -100..=100 (sfizz's additive pan target). Amounts wider
    /// than 100 are kept so a region at `pan=-100` plus `pan_oncc10=200` can
    /// sweep the full range.
    pub pan_oncc: Vec<CcSource>,
    /// `amp_veltrack_onccN`, in percent, added to `amp_veltrack`.
    pub amp_veltrack_oncc: Vec<CcSource>,
    /// `ampeg_release_onccN`, in seconds, added to `release`.
    pub release_oncc: Vec<CcSource>,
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
            cc_conditions: Vec::new(),
            amplitude_oncc: Vec::new(),
            pan_oncc: Vec::new(),
            amp_veltrack_oncc: Vec::new(),
            release_oncc: Vec::new(),
            bend_up: 200.0,
            bend_down: -200.0,
            lochan: 1,
            hichan: 16,
            on_cc64: None,
            velcurve: Vec::new(),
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
    /// Initial MIDI controller values from `set_ccN`, in file order (a later
    /// value for the same controller wins).
    pub set_cc: Vec<(u8, u8)>,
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
    let mut include = |name: &str| Ok(include(name));
    parse_sfz_cancellable(text, &mut include, &|| false)
}

/// Bounded, cancellable SFZ parser used by asynchronous preview resolution.
/// Include callbacks return an error immediately on a missing/unsafe/unreadable
/// include instead of allowing expansion to continue.
pub fn parse_sfz_cancellable(
    text: &str,
    include: &mut dyn FnMut(&str) -> Result<Option<String>, String>,
    cancelled: &dyn Fn() -> bool,
) -> Result<SfzInstrument, SfzError> {
    let mut budget = ExpansionBudget::new(text.len())?;
    // Karoryfer's instruments name their sample folder in an ARIA bank file,
    // which Rusty does not read. A `#define` in the SFZ replaces this.
    let mut defines = HashMap::from([("$sample_dir".to_string(), "../Samples".to_string())]);
    let mut expanded = String::new();
    expand(
        text,
        include,
        &mut defines,
        &mut expanded,
        0,
        &mut budget,
        cancelled,
    )?;
    parse_expanded(&expanded, &mut budget, cancelled)
}

fn strip_comments(
    text: &str,
    budget: &mut ExpansionBudget,
    cancelled: &dyn Fn() -> bool,
) -> Result<String, SfzError> {
    budget.charge_work(text.len())?;
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        budget.check_cancel(cancelled)?;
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
    Ok(out)
}

/// Where the next `#define` or `#include` starts. A `#` inside a word, such as
/// a sample called `C#4.wav`, is not a directive.
fn next_directive(line: &str) -> Option<usize> {
    line.match_indices('#').map(|(at, _)| at).find(|&at| {
        let word = &line[at..];
        let after = word
            .strip_prefix("#define")
            .or_else(|| word.strip_prefix("#include"));
        after.is_some_and(|after| {
            after.is_empty()
                || after.starts_with(|c: char| c.is_whitespace() || c == '"' || c == '$')
        }) && line[..at]
            .chars()
            .next_back()
            .is_none_or(|before| before.is_whitespace() || before == '>')
    })
}

/// The first word of `text`, and what follows it.
fn split_word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    text.split_at(text.find(char::is_whitespace).unwrap_or(text.len()))
}

#[allow(clippy::too_many_arguments)]
fn expand(
    text: &str,
    include: &mut dyn FnMut(&str) -> Result<Option<String>, String>,
    defines: &mut HashMap<String, String>,
    out: &mut String,
    depth: usize,
    budget: &mut ExpansionBudget,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), SfzError> {
    budget.check_cancel(cancelled)?;
    if depth > 16 {
        return Err(SfzError("#include nested too deeply".into()));
    }
    let cleaned = strip_comments(text, budget, cancelled)?;
    for line in cleaned.lines() {
        budget.check_cancel(cancelled)?;
        // Directives take effect where they stand, so one line can hold
        // `<region> #define $KEY 21 lokey=21 #include "sample.txt"`.
        let mut rest = line;
        while let Some(at) = next_directive(rest) {
            budget.check_cancel(cancelled)?;
            if !rest[..at].trim().is_empty() {
                push_line(&rest[..at], defines, out, budget, cancelled)?;
            }
            rest = &rest[at..];
            if let Some(after) = rest.strip_prefix("#define") {
                budget.define_count = budget.define_count.saturating_add(1);
                if budget.define_count > MAX_SFZ_DEFINES {
                    return Err(SfzError(format!(
                        "SFZ define count exceeds {MAX_SFZ_DEFINES} limit"
                    )));
                }
                let (name, after) = split_word(after);
                let (value, after) = split_word(after);
                rest = after;
                if value.is_empty() {
                    continue;
                }
                budget.define_bytes = budget
                    .define_bytes
                    .saturating_add(name.len())
                    .saturating_add(value.len());
                if budget.define_bytes > MAX_SFZ_DEFINE_BYTES {
                    return Err(SfzError(format!(
                        "SFZ definitions exceed {MAX_SFZ_DEFINE_BYTES} byte limit"
                    )));
                }
                defines.insert(name.to_string(), value.to_string());
                continue;
            }
            budget.includes = budget.includes.saturating_add(1);
            if budget.includes > MAX_SFZ_INCLUDES {
                return Err(SfzError(format!(
                    "#include expansion exceeds {MAX_SFZ_INCLUDES} include limit"
                )));
            }
            let after = rest["#include".len()..].trim();
            let (name, after) = after
                .strip_prefix('"')
                .and_then(|quoted| quoted.split_once('"'))
                .unwrap_or((after.trim_matches('"'), ""));
            rest = after;
            let name = substitute(name, defines, room(out), budget, cancelled)?;
            match include(&name) {
                Ok(Some(body)) => {
                    budget.charge_input(body.len())?;
                    expand(&body, include, defines, out, depth + 1, budget, cancelled)?;
                }
                Ok(None) => {}
                Err(error) => {
                    return Err(SfzError(format!("include is unavailable: {error}")));
                }
            }
        }
        if !rest.trim().is_empty() {
            push_line(rest, defines, out, budget, cancelled)?;
        }
    }
    Ok(())
}

/// Bytes the expanded text can still take, after a line break.
fn room(out: &str) -> usize {
    MAX_SFZ_EXPANSION_BYTES
        .saturating_sub(out.len())
        .saturating_sub(1)
}

/// Add one line without directives to the expanded text.
fn push_line(
    line: &str,
    defines: &HashMap<String, String>,
    out: &mut String,
    budget: &mut ExpansionBudget,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), SfzError> {
    let line = substitute(line, defines, room(out), budget, cancelled)?;
    if out.len().saturating_add(line.len()).saturating_add(1) > MAX_SFZ_EXPANSION_BYTES {
        return Err(SfzError(format!(
            "expanded SFZ exceeds {MAX_SFZ_EXPANSION_BYTES} byte limit"
        )));
    }
    out.push_str(&line);
    out.push('\n');
    Ok(())
}

fn substitute(
    line: &str,
    defines: &HashMap<String, String>,
    max_len: usize,
    budget: &mut ExpansionBudget,
    cancelled: &dyn Fn() -> bool,
) -> Result<String, SfzError> {
    if line.len() > max_len {
        return Err(SfzError(format!(
            "expanded SFZ exceeds {MAX_SFZ_EXPANSION_BYTES} byte limit"
        )));
    }
    if !line.contains('$') {
        return Ok(line.to_string());
    }
    let mut names: Vec<&String> = defines.keys().collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    let mut current = line.to_string();
    for name in names {
        budget.check_cancel(cancelled)?;
        budget.charge_work(current.len())?;
        if !current.contains(name.as_str()) {
            continue;
        }
        let replacement = &defines[name];
        let mut new_len = current.len();
        for (index, (_, matched)) in current.match_indices(name.as_str()).enumerate() {
            if index % 1024 == 0 {
                budget.check_cancel(cancelled)?;
            }
            new_len = new_len
                .saturating_sub(matched.len())
                .saturating_add(replacement.len());
            if new_len > max_len {
                return Err(SfzError(format!(
                    "expanded SFZ exceeds {MAX_SFZ_EXPANSION_BYTES} byte limit"
                )));
            }
        }
        let mut next = String::with_capacity(new_len);
        let mut last = 0;
        for (index, (start, matched)) in current.match_indices(name.as_str()).enumerate() {
            if index % 1024 == 0 {
                budget.check_cancel(cancelled)?;
            }
            next.push_str(&current[last..start]);
            next.push_str(replacement);
            last = start + matched.len();
        }
        next.push_str(&current[last..]);
        current = next;
    }
    Ok(current)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Control,
    Global,
    Master,
    Group,
    Region,
}

type SfzToken<'a> = (Option<&'a str>, &'a str, &'a str);

/// Split one line into `<header>` tokens and `opcode=value` pairs. A value
/// runs to the next opcode, so sample paths may contain spaces.
fn tokens<'a>(
    line: &'a str,
    budget: &mut ExpansionBudget,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<SfzToken<'a>>, SfzError> {
    let mut out = Vec::new();
    let mut rest = line;
    loop {
        budget.check_cancel(cancelled)?;
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        budget.tokens = budget.tokens.saturating_add(1);
        if budget.tokens > MAX_SFZ_TOKENS {
            return Err(SfzError(format!(
                "SFZ token count exceeds {MAX_SFZ_TOKENS} limit"
            )));
        }
        if rest.starts_with('<') {
            let Some(end) = rest.find('>') else { break };
            budget.charge_work(end + 1)?;
            out.push((Some(&rest[1..end]), "", ""));
            rest = &rest[end + 1..];
            continue;
        }
        let Some(eq) = rest.find('=') else { break };
        budget.charge_work(eq + 1)?;
        let name = rest[..eq].trim();
        let after = &rest[eq + 1..];
        // The value ends where the next `name=` or `<header>` begins.
        let mut end = after.len();
        let bytes = after.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if i % 4096 == 0 {
                budget.check_cancel(cancelled)?;
                budget.charge_work(1)?;
            }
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
    Ok(out)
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

/// The start of a sample path, short enough to keep in a message.
fn shortened_sample(default_path: &str, sample: &str) -> String {
    let mut prefix = String::new();
    let mut truncated = false;
    for ch in default_path.chars().chain(sample.chars()) {
        if prefix.len() + ch.len_utf8() > MAX_SFZ_MESSAGE_SAMPLE_BYTES {
            truncated = true;
            break;
        }
        prefix.push(if ch == '\\' { '/' } else { ch });
    }
    if truncated {
        prefix.push('…');
    }
    prefix
}

/// What the merged headers say that is only known once all are read.
struct RegionBuild {
    key_set: bool,
    center_set: bool,
    /// `global_volume`, `master_volume` and `group_volume` in dB. They add to
    /// the region's own volume instead of replacing it.
    header_volume: [f32; 3],
    /// The curve of each controller per [`CcTarget`], 0 when none is given.
    /// Resolved last, as a curve can stand before its amount.
    curves: [[u8; 128]; 4],
}

impl Default for RegionBuild {
    fn default() -> Self {
        Self {
            key_set: false,
            center_set: false,
            header_volume: [0.0; 3],
            curves: [[0; 128]; 4],
        }
    }
}

impl SfzRegion {
    fn sources_mut(&mut self, target: CcTarget) -> &mut Vec<CcSource> {
        match target {
            CcTarget::Amplitude => &mut self.amplitude_oncc,
            CcTarget::Pan => &mut self.pan_oncc,
            CcTarget::VelTrack => &mut self.amp_veltrack_oncc,
            CcTarget::Release => &mut self.release_oncc,
        }
    }
}

fn finish_region(
    region: Option<Vec<(String, String)>>,
    levels: &[Vec<(String, String)>; 4],
    default_path: &str,
    offsets: (i32, i32),
    budget: &mut ExpansionBudget,
    cancelled: &dyn Fn() -> bool,
    inst: &mut SfzInstrument,
) -> Result<(), SfzError> {
    let Some(own) = region else {
        return Ok(());
    };
    budget.check_cancel(cancelled)?;
    if budget.regions >= MAX_SFZ_REGIONS {
        return Err(SfzError(format!(
            "SFZ region count exceeds {MAX_SFZ_REGIONS} limit"
        )));
    }
    let mut r = SfzRegion::default();
    let mut build = RegionBuild::default();
    for (name, value) in levels.iter().flatten().chain(own.iter()) {
        budget.check_cancel(cancelled)?;
        budget.charge_work(name.len().saturating_add(value.len()).saturating_add(1))?;
        if name == "sample" && value.len() > MAX_SFZ_RETAINED_SAMPLE_BYTES {
            return Err(SfzError(format!(
                "SFZ retained sample paths exceed {MAX_SFZ_RETAINED_SAMPLE_BYTES} byte limit"
            )));
        }
        apply(&mut r, name, value, &mut build, offsets);
    }
    r.volume += build.header_volume.iter().sum::<f32>();
    for target in CcTarget::ALL {
        for source in r.sources_mut(target) {
            source.curve = build.curves[target as usize][usize::from(source.cc)];
        }
    }
    if r.sample.is_empty() || r.sample.starts_with('*') {
        return Ok(()); // generators (*sine, *noise) are not supported
    }
    if !build.key_set && !build.center_set {
        r.pitch_keycenter = 60;
    }
    let joined_len = default_path.len().saturating_add(r.sample.len());
    if joined_len > MAX_SFZ_RETAINED_SAMPLE_BYTES.saturating_sub(budget.retained_sample_bytes) {
        return Err(SfzError(format!(
            "SFZ retained sample paths exceed {MAX_SFZ_RETAINED_SAMPLE_BYTES} byte limit"
        )));
    }
    // A reversed range can never match a key or velocity, so the region would
    // silently never play. Drop it and say so instead. The rest still plays,
    // so past the limit only the number of such zones is kept.
    if r.lokey > r.hikey || r.lovel > r.hivel {
        if inst.approximations.len() >= MAX_SFZ_ZONE_MESSAGES {
            budget.unnamed_zones += 1;
            return Ok(());
        }
        inst.approximations.push(format!(
            "{}: invalid zone range key {}-{}, velocity {}-{}; region skipped",
            shortened_sample(default_path, &r.sample),
            r.lokey,
            r.hikey,
            r.lovel,
            r.hivel
        ));
        return Ok(());
    }
    budget.regions += 1;
    budget.retained_sample_bytes += joined_len;
    let joined = format!("{default_path}{}", r.sample).replace('\\', "/");
    r.sample = joined;
    inst.regions.push(r);
    Ok(())
}

fn parse_expanded(
    text: &str,
    budget: &mut ExpansionBudget,
    cancelled: &dyn Fn() -> bool,
) -> Result<SfzInstrument, SfzError> {
    let mut inst = SfzInstrument::default();
    let mut default_path = String::new();
    let mut octave_offset = 0_i32;
    let mut note_offset = 0_i32;
    let mut levels: [Vec<(String, String)>; 4] = Default::default();
    let mut current = Level::Control;
    let mut region: Option<Vec<(String, String)>> = None;
    let mut used_opcodes: HashMap<String, usize> = HashMap::new();

    for line in text.lines() {
        budget.check_cancel(cancelled)?;
        budget.charge_work(line.len())?;
        let line_tokens = tokens(line, budget, cancelled)?;
        for (header, name, value) in line_tokens {
            budget.check_cancel(cancelled)?;
            if let Some(header) = header {
                if current == Level::Region {
                    finish_region(
                        region.take(),
                        &levels,
                        &default_path,
                        (octave_offset, note_offset),
                        budget,
                        cancelled,
                        &mut inst,
                    )?;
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
            budget.charge_work(name.len().saturating_add(value.len()).saturating_add(1))?;
            *used_opcodes.entry(name.to_string()).or_default() += 1;
            // `set_ccN` is an instrument setting wherever it appears: it gives
            // a controller its value when the instrument loads.
            if let Some(controller) = cc_opcode(name, "set_cc") {
                let value = value.parse::<i32>().unwrap_or(0).clamp(0, 127) as u8;
                inst.set_cc.push((controller, value));
                continue;
            }
            // The same with a 0..=1 value.
            if let Some(controller) = cc_opcode(name, "set_hdcc") {
                let value = finite(value.parse().unwrap_or(0.0)).clamp(0.0, 1.0);
                inst.set_cc
                    .push((controller, (value * 127.0).round() as u8));
                continue;
            }
            if matches!(cc_modulation(name), Some((_, true, _))) && built_in_curve(value).is_none()
            {
                *inst.unsupported.entry(name.to_string()).or_default() += 1;
            }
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
                    other => {
                        if !is_supported_opcode(other) {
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
        finish_region(
            region.take(),
            &levels,
            &default_path,
            (octave_offset, note_offset),
            budget,
            cancelled,
            &mut inst,
        )?;
    }
    let used_dynamic_envelope = used_opcodes.contains_key("ampeg_dynamic");
    for (name, count) in used_opcodes {
        if !is_supported_opcode(&name) && !inst.unsupported.contains_key(&name) {
            inst.unsupported.insert(name, count);
        }
    }
    if budget.unnamed_zones > 0 {
        inst.approximations.push(format!(
            "{} more zones with an invalid range skipped",
            budget.unnamed_zones
        ));
    }
    if used_dynamic_envelope && inst.regions.iter().any(|r| !r.release_oncc.is_empty()) {
        inst.approximations.push(
            "release times follow their controller when a note starts, not while it rings".into(),
        );
    }
    open_a_silent_instrument(&mut inst, budget, cancelled)?;
    Ok(inst)
}

/// Some files mix layers with controllers they never set, and leave it to the
/// player to turn one up. Loaded like that, no key makes a sound. When nothing
/// can play, start the first layer's controllers open and say so.
fn open_a_silent_instrument(
    inst: &mut SfzInstrument,
    budget: &mut ExpansionBudget,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), SfzError> {
    let mut set = [None; 128];
    for &(cc, value) in &inst.set_cc {
        set[usize::from(cc)] = Some(value);
    }
    let mut first_openable: Option<Vec<(u8, u8)>> = None;
    for r in &inst.regions {
        budget.check_cancel(cancelled)?;
        budget.charge_work(r.cc_conditions.len().saturating_add(1))?;
        // Tracks play channel 1; releases and pedal noises need a note first.
        if r.trigger == Trigger::Release || r.on_cc64.is_some() || r.lochan > 1 {
            continue;
        }
        let closed = r.cc_conditions.iter().filter(|&&(cc, lo, hi)| {
            let value = set[usize::from(cc)].unwrap_or(conventional_cc(cc));
            !(lo..=hi).contains(&value)
        });
        if closed.clone().next().is_none() {
            return Ok(());
        }
        // Volume, expression and the sustain pedal are the player's own.
        if first_openable.is_none()
            && closed.clone().all(|&(cc, lo, hi)| {
                lo <= hi && !matches!(cc, 7 | 11 | 64) && set[usize::from(cc)].is_none()
            })
        {
            first_openable = Some(closed.map(|&(cc, _, hi)| (cc, hi)).collect());
        }
    }
    for (cc, value) in first_openable.into_iter().flatten() {
        inst.set_cc.push((cc, value));
        inst.approximations.push(format!(
            "every layer waits for a controller this file never sets; CC{cc} starts at {value}"
        ));
    }
    Ok(())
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
    build: &mut RegionBuild,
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
                if !build.center_set {
                    r.pitch_keycenter = n;
                }
                build.key_set = true;
            }
        }
        "lokey" => r.lokey = note(value).unwrap_or(r.lokey),
        "hikey" => r.hikey = note(value).unwrap_or(r.hikey),
        "pitch_keycenter" => {
            if let Some(n) = note(value) {
                r.pitch_keycenter = n;
                build.center_set = true;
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
        "global_volume" => build.header_volume[0] = header_volume(f()),
        "master_volume" => build.header_volume[1] = header_volume(f()),
        "group_volume" => build.header_volume[2] = header_volume(f()),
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
        "sw_lokey" | "sw_hikey" | "sw_default" | "polyphony" => {}
        other if other.starts_with("amp_velcurve_") => {
            if let Ok(v) = other["amp_velcurve_".len()..].parse::<u8>() {
                r.velcurve.retain(|p| p.0 != v);
                r.velcurve.push((v.min(127), f().clamp(0.0, 1.0)));
                r.velcurve.sort_by_key(|p| p.0);
            }
        }
        // Other opcodes are counted as unsupported in parse_expanded.
        other => {
            if let Some(cc) = cc_opcode(other, "locc") {
                set_cc_condition(&mut r.cc_conditions, cc, Some(vel()), None);
            } else if let Some(cc) = cc_opcode(other, "hicc") {
                set_cc_condition(&mut r.cc_conditions, cc, None, Some(vel()));
            } else if let Some((target, true, cc)) = cc_modulation(other) {
                build.curves[target as usize][usize::from(cc)] = built_in_curve(value).unwrap_or(0);
            } else if let Some((target, false, cc)) = cc_modulation(other) {
                set_cc_modulation(r.sources_mut(target), cc, finite(f()));
            }
        }
    }
}

/// A non-finite opcode value (only possible for literal `nan`/`inf`) becomes
/// 0 instead of poisoning the DSP.
fn finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// The number of a curve every SFZ player knows, or `None` for one the file
/// defines itself.
fn built_in_curve(value: &str) -> Option<u8> {
    value
        .parse()
        .ok()
        .filter(|curve| *curve <= LAST_BUILT_IN_CURVE)
}

/// A header's dB value, within the range sfizz accepts.
fn header_volume(value: f32) -> f32 {
    finite(value).clamp(-144.0, 48.0)
}

/// Set a controller modulation amount. An opcode at a lower scope, or a
/// repeated declaration, replaces the amount for the same controller; it does
/// not stack a second modulation source.
fn set_cc_modulation(list: &mut Vec<CcSource>, cc: u8, amount: f32) {
    if let Some(entry) = list.iter_mut().find(|entry| entry.cc == cc) {
        entry.amount = amount;
    } else {
        list.push(CcSource {
            cc,
            amount,
            curve: 0,
        });
    }
}

/// Set the low or high bound of a controller's condition, creating it with
/// the SFZ defaults (0 and 127) when it is first seen.
fn set_cc_condition(list: &mut Vec<(u8, u8, u8)>, cc: u8, lo: Option<u8>, hi: Option<u8>) {
    if let Some(entry) = list.iter_mut().find(|entry| entry.0 == cc) {
        if let Some(lo) = lo {
            entry.1 = lo;
        }
        if let Some(hi) = hi {
            entry.2 = hi;
        }
    } else {
        list.push((cc, lo.unwrap_or(0), hi.unwrap_or(127)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Straight-line controller sources.
    fn sources(list: &[(u8, f32)]) -> Vec<CcSource> {
        list.iter()
            .map(|&(cc, amount)| CcSource {
                cc,
                amount,
                curve: 0,
            })
            .collect()
    }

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
    fn include_expansion_budget_is_bounded() {
        let text = "#include \"inc.sfz\"\n".repeat(MAX_SFZ_INCLUDES + 1);
        let mut include = |_name: &str| Some("<region> sample=a.wav".to_string());
        let error = parse_sfz(&text, &mut include).unwrap_err();
        assert!(error.to_string().contains("include limit"), "{error}");
        let mut huge = String::from("//");
        huge.push_str(&"x".repeat(MAX_SFZ_EXPANSION_BYTES));
        let error = parse_sfz(&huge, &mut |_| None).unwrap_err();
        assert!(error.to_string().contains("byte limit"), "{error}");
    }

    #[test]
    fn substitution_amplification_is_rejected_before_allocating_output() {
        let value = "a".repeat(1024);
        let text = format!("#define $B {value}\n{}\n", "$B".repeat(9_000));
        assert!(text.len() < 100_000);
        let error = parse_sfz(&text, &mut |_| None).unwrap_err();
        assert!(error.to_string().contains("byte limit"), "{error}");

        let control = parse_sfz(
            "#define $S kick.wav\n<region> sample=$S key=60\n",
            &mut |_| None,
        )
        .unwrap();
        assert_eq!(control.regions[0].sample, "kick.wav");
    }

    #[test]
    fn cumulative_include_input_and_region_work_are_bounded() {
        let body = format!("// {}\n", "x".repeat(512 * 1024));
        let text = "#include \"comments.inc\"\n".repeat(40);
        let error = parse_sfz(&text, &mut |_| Some(body.clone())).unwrap_err();
        assert!(error.to_string().contains("cumulative input"), "{error}");

        let regions = "<region> sample=a.wav key=60\n".repeat(MAX_SFZ_REGIONS + 1);
        let error = parse_sfz(&regions, &mut |_| None).unwrap_err();
        assert!(error.to_string().contains("region count"), "{error}");

        let large_sample = "p".repeat(1024 * 1024);
        let inherited = format!(
            "<global> sample={large_sample}\n{}",
            "<region> key=60\n".repeat(5)
        );
        let error = parse_sfz(&inherited, &mut |_| None).unwrap_err();
        assert!(
            error.to_string().contains("retained sample paths"),
            "{error}"
        );
    }

    #[test]
    fn impossible_zones_cost_little_and_never_refuse_the_instrument() {
        let huge = "p".repeat(1024 * 1024);
        let text = format!("<control> default_path={huge}\n")
            + &"<region> sample=a.wav key=60 hikey=59\n".repeat(8)
            + "<control> default_path=\n<region> sample=good.wav key=60\n";
        let inst = parse_sfz(&text, &mut |_| None).unwrap();
        assert_eq!(inst.regions.len(), 1);
        assert_eq!(inst.approximations.len(), 8);
        assert!(inst.approximations.iter().all(|note| note.len() < 512));
        assert!(inst.approximations[0].contains('…'));

        // More of them than an instrument may have zones, then one that plays.
        let text = "<region> sample=a.wav lovel=100 hivel=1\n".repeat(MAX_SFZ_REGIONS)
            + &"<region> sample=*noise\n".repeat(MAX_SFZ_REGIONS)
            + "<region> sample=good.wav\n";
        let inst = parse_sfz(&text, &mut |_| None).unwrap();
        assert_eq!(inst.regions.len(), 1);
        assert_eq!(inst.approximations.len(), MAX_SFZ_ZONE_MESSAGES + 1);
        assert_eq!(
            inst.approximations.last().unwrap(),
            "9240 more zones with an invalid range skipped"
        );
    }

    #[test]
    fn cancellation_checks_substitution_and_region_finalization() {
        use std::cell::Cell;
        let mut defines = HashMap::new();
        defines.insert("$B".to_string(), "x".repeat(100));
        let mut budget = ExpansionBudget::new(1_000).unwrap();
        let calls = Cell::new(0_usize);
        let cancel = || {
            calls.set(calls.get() + 1);
            calls.get() > 2
        };
        let line = "$B".repeat(100);
        let error = substitute(&line, &defines, 100_000, &mut budget, &cancel).unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error}");
        assert!(calls.get() >= 3);

        // Cancellation is observed inside region finalization before the
        // region is retained.
        let mut budget = ExpansionBudget::new(1_000).unwrap();
        let mut inst = SfzInstrument::default();
        let error = finish_region(
            Some(vec![("sample".into(), "a.wav".into())]),
            &Default::default(),
            "",
            (0, 0),
            &mut budget,
            &|| true,
            &mut inst,
        )
        .unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error}");
        assert!(inst.regions.is_empty());
        assert!(inst.approximations.is_empty());

        // A cancellation that flips during inherited/own opcode application
        // also stops before path joining.
        let mut budget = ExpansionBudget::new(1_000).unwrap();
        let calls = Cell::new(0_usize);
        let cancel = || {
            calls.set(calls.get() + 1);
            calls.get() > 1
        };
        let mut levels: [Vec<(String, String)>; 4] = Default::default();
        levels[1].push(("tune".into(), "3".into()));
        let error = finish_region(
            Some(vec![
                ("sample".into(), "a.wav".into()),
                ("key".into(), "60".into()),
            ]),
            &levels,
            "",
            (0, 0),
            &mut budget,
            &cancel,
            &mut inst,
        )
        .unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error}");
        assert!(inst.regions.is_empty());
    }

    #[test]
    fn cancellable_parse_stops_inside_expansion_and_propagates_include_errors() {
        use std::cell::Cell;
        let text = "<region> sample=a.wav key=60\n".repeat(2_000);
        let calls = Cell::new(0_usize);
        let cancel = || {
            calls.set(calls.get() + 1);
            calls.get() > 10
        };
        let mut include = |_name: &str| Err("missing include: x.sfz".to_string());
        let error = parse_sfz_cancellable(&text, &mut include, &cancel).unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error}");

        let error = parse_sfz_cancellable(
            "#include \"x.sfz\"\n<region> sample=a.wav",
            &mut |_| Err("missing include: x.sfz".to_string()),
            &|| false,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("include is unavailable")
                && error.to_string().contains("missing include"),
            "{error}"
        );
    }

    #[test]
    fn region_limit_admits_the_exact_edge_and_rejects_the_next() {
        // Literal counts, so changing the limit has to be a deliberate edit.
        let line = "<region> sample=a.wav key=60\n";
        let inst = parse(&line.repeat(10_240));
        assert_eq!(inst.regions.len(), 10_240);

        let error = parse_sfz(&line.repeat(10_241), &mut |_| None).unwrap_err();
        assert_eq!(
            error.to_string(),
            "SFZ region count exceeds 10240 limit",
            "one region past the edge is rejected, not truncated"
        );
    }

    #[test]
    fn keyswitched_instrument_with_8448_regions_parses_completely() {
        use std::fmt::Write as _;
        // 12 keyswitches x 44 keys x 4 velocity layers x 4 round robins, with
        // 1,548 distinct samples: the scale of a large real keyswitched bass.
        let mut text = String::from(
            "<control> default_path=samples/\n\
             <global> sw_lokey=24 sw_hikey=35 sw_default=24 ampeg_release=0.3\n",
        );
        let mut index = 0_usize;
        for switch in 24..36 {
            writeln!(text, "<group> sw_last={switch}").unwrap();
            for key in 40..84 {
                for layer in 0..4 {
                    let (lovel, hivel) = ((layer * 32).max(1), layer * 32 + 31);
                    for robin in 1..=4 {
                        writeln!(
                            text,
                            "<region> sample=s{}.wav key={key} lovel={lovel} hivel={hivel} \
                             seq_length=4 seq_position={robin}",
                            index % 1_548
                        )
                        .unwrap();
                        index += 1;
                    }
                }
            }
        }
        assert_eq!(index, 8_448);

        let inst = parse(&text);
        assert_eq!(inst.regions.len(), 8_448);
        let samples: std::collections::BTreeSet<&str> =
            inst.regions.iter().map(|r| r.sample.as_str()).collect();
        assert_eq!(samples.len(), 1_548);
        assert_eq!((inst.sw_lokey, inst.sw_hikey), (Some(24), Some(35)));
        assert_eq!(inst.sw_default, Some(24));
        for switch in 24..36 {
            let count = inst
                .regions
                .iter()
                .filter(|r| r.sw_last == Some(switch))
                .count();
            assert_eq!(count, 704, "keyswitch {switch}");
        }
        let last = inst.regions.last().unwrap();
        assert_eq!(last.sample, format!("samples/s{}.wav", 8_447 % 1_548));
        assert_eq!((last.lokey, last.hikey, last.pitch_keycenter), (83, 83, 83));
        assert_eq!((last.lovel, last.hivel), (96, 127));
        assert_eq!((last.seq_length, last.seq_position), (4, 4));
        assert_eq!(last.release, 0.3);
        assert!(inst.approximations.is_empty(), "{:?}", inst.approximations);
        assert!(inst.unsupported.is_empty(), "{:?}", inst.unsupported);
    }

    #[test]
    fn other_budgets_still_stop_parsing_beyond_8192_regions() {
        use std::cell::Cell;
        // 30 tokens per region: the token budget runs out in region 8,739.
        let dense = format!("<region> sample=a.wav{}\n", " tune=1".repeat(28)).repeat(9_000);
        let error = parse_sfz(&dense, &mut |_| None).unwrap_err();
        assert!(error.to_string().contains("token count"), "{error}");

        // 480 retained path bytes per region: also exhausted at region 8,739.
        let inherited = format!(
            "<global> sample={}\n{}",
            "p".repeat(480),
            "<region> key=60\n".repeat(9_000)
        );
        let error = parse_sfz(&inherited, &mut |_| None).unwrap_err();
        assert!(
            error.to_string().contains("retained sample paths"),
            "{error}"
        );

        // Cancellation is still polled while the last regions are finished.
        let text = "<region> sample=a.wav key=60\n".repeat(8_448);
        let calls = Cell::new(0_usize);
        let count = || {
            calls.set(calls.get() + 1);
            false
        };
        let inst = parse_sfz_cancellable(&text, &mut |_| Ok(None), &count).unwrap();
        assert_eq!(inst.regions.len(), 8_448);
        let allowed = calls.replace(0) - 10;
        let cancel = || {
            calls.set(calls.get() + 1);
            calls.get() > allowed
        };
        let error = parse_sfz_cancellable(&text, &mut |_| Ok(None), &cancel).unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error}");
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
    fn cc_conditions_cover_every_controller() {
        let inst = parse(
            "<region> sample=a.wav locc1=10 hicc1=20 locc74=30 hicc74=100\n\
             <region> sample=b.wav hicc64=63\n\
             <region> sample=c.wav locc91=1",
        );
        assert_eq!(
            inst.regions[0].cc_conditions,
            vec![(1, 10, 20), (74, 30, 100)]
        );
        assert_eq!(
            inst.regions[1].cc_conditions,
            vec![(64, 0, 63)],
            "a lone hiccN keeps the loccN default of 0"
        );
        assert_eq!(inst.regions[2].cc_conditions, vec![(91, 1, 127)]);
        assert!(inst.unsupported.is_empty(), "{:?}", inst.unsupported);
        // The sustain pedal region trigger is separate from the condition.
        assert_eq!(inst.regions[1].on_cc64, None);
    }

    #[test]
    fn set_cc_and_amplitude_pan_modulation() {
        let inst = parse(
            "<control> set_cc7=100 set_cc91=127\n\
             <region> sample=a.wav amplitude_oncc91=100 pan_oncc10=-100 amplitude_oncc200=5 loccfoo=1",
        );
        assert_eq!(inst.set_cc, vec![(7, 100), (91, 127)]);
        let r = &inst.regions[0];
        assert_eq!(r.amplitude_oncc, sources(&[(91, 100.0)]));
        assert_eq!(r.pan_oncc, sources(&[(10, -100.0)]));
        // A numbered family needs a valid controller number.
        assert_eq!(inst.unsupported.get("amplitude_oncc200"), Some(&1));
        assert_eq!(inst.unsupported.get("loccfoo"), Some(&1));
    }

    #[test]
    fn inherited_and_repeated_modulation_opcodes_override() {
        let inst = parse(
            "<global> amplitude_oncc1=100 pan_oncc10=-100 amplitude_oncc74=25 locc1=10 hicc1=100\n\
             <group> amplitude_oncc1=50 pan_oncc10=200 locc1=20\n\
             <region> sample=a.wav amplitude_oncc1=75 amplitude_oncc1=80 pan_oncc10=-50 hicc1=90\n\
             <region> sample=b.wav",
        );
        assert_eq!(
            inst.regions[0].amplitude_oncc,
            sources(&[(1, 80.0), (74, 25.0)]),
            "the last declaration of the same opcode wins, not appends"
        );
        assert_eq!(
            inst.regions[0].pan_oncc,
            sources(&[(10, -50.0)]),
            "a region pan_oncc overrides the inherited one"
        );
        assert_eq!(
            inst.regions[0].cc_conditions,
            vec![(1, 20, 90)],
            "loccN and hiccN inherit and override independently"
        );
        assert_eq!(
            inst.regions[1].amplitude_oncc,
            sources(&[(1, 50.0), (74, 25.0)]),
            "each controller keeps one entry at the inherited amount"
        );
        assert_eq!(inst.regions[1].pan_oncc, sources(&[(10, 200.0)]));
        assert_eq!(inst.regions[1].cc_conditions, vec![(1, 20, 100)]);
        assert!(inst.unsupported.is_empty(), "{:?}", inst.unsupported);
    }

    #[test]
    fn extended_modulation_amounts_are_kept() {
        let inst = parse(
            "<region> sample=a.wav amplitude_oncc1=200 pan=-100 pan_oncc10=200 \
             amplitude_oncc2=10000 pan_oncc11=-300",
        );
        let r = &inst.regions[0];
        assert_eq!(
            r.amplitude_oncc,
            sources(&[(1, 200.0), (2, 10_000.0)]),
            "extended amplitude modulation amounts are not clamped to 100"
        );
        assert_eq!(
            r.pan_oncc,
            sources(&[(10, 200.0), (11, -300.0)]),
            "pan modulation amounts wider than the final pan range are kept"
        );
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

    #[test]
    fn directives_work_in_the_middle_of_a_line() {
        // Headroom Piano maps every key on one line and shares one body.
        let inst = parse_sfz(
            "#define $EXT flac\n<group> #include \"keys\"\n<region> sample=last.wav",
            &mut |name| {
                Some(match name {
                    "keys" => "<region> #define $K 21 lokey=21 hikey=22 #include \"body\"\n\
                               <region> #define $K 24 lokey=23 hikey=25 #include \"body\" pan=5\n"
                        .into(),
                    "body" => "sample=P $K.$EXT\npitch_keycenter=$K\n".into(),
                    other => panic!("unexpected include {other}"),
                })
            },
        )
        .unwrap();
        let zones: Vec<_> = inst
            .regions
            .iter()
            .map(|r| {
                (
                    r.sample.as_str(),
                    r.lokey,
                    r.hikey,
                    r.pitch_keycenter,
                    r.pan,
                )
            })
            .collect();
        assert_eq!(
            zones,
            [
                ("P 21.flac", 21, 22, 21, 0.0),
                ("P 24.flac", 23, 25, 24, 5.0),
                ("last.wav", 0, 127, 60, 0.0),
            ]
        );
        // Two includes on one line, and a `#` that is part of a file name.
        let inst = parse_sfz(
            "<master> #include \"a\" #include \"b\"\n<region> sample=C#4 #1.wav",
            &mut |name| Some(format!("<region> sample={name}.wav\n")),
        )
        .unwrap();
        let names: Vec<_> = inst.regions.iter().map(|r| r.sample.as_str()).collect();
        assert_eq!(names, ["a.wav", "b.wav", "C#4 #1.wav"]);
    }

    #[test]
    fn inline_includes_keep_the_limits() {
        let text = "#include \"x\" ".repeat(MAX_SFZ_INCLUDES + 1);
        let error = parse_sfz(&text, &mut |_| Some(String::new())).unwrap_err();
        assert!(error.0.contains("include limit"), "{error}");
        let text = "#define $A 1 ".repeat(MAX_SFZ_DEFINES + 1);
        let error = parse_sfz(&text, &mut |_| None).unwrap_err();
        assert!(error.0.contains("define count"), "{error}");
        let error = parse_sfz("<region> #include \"x\"", &mut |_| {
            Some("<region> #include \"x\"".into())
        })
        .unwrap_err();
        assert!(error.0.contains("nested too deeply"), "{error}");
    }

    #[test]
    fn sample_dir_has_a_value_when_the_file_gives_none() {
        let text = "<control> default_path=$sample_dir/\n<region> sample=a\\b.wav";
        assert_eq!(parse(text).regions[0].sample, "../Samples/a/b.wav");
        let own = parse(&format!("#define $sample_dir Mine\n{text}"));
        assert_eq!(own.regions[0].sample, "Mine/a/b.wav");
    }

    #[test]
    fn set_hdcc_and_header_volumes() {
        let inst = parse(
            "<control> set_hdcc80=0.5 set_hdcc81=1 set_hdcc82=0 set_hdcc83=7 set_hdcc84=nan\n\
             <global> global_volume=-6 volume=1 <master> master_volume=2\n\
             <group> group_volume=3 <region> sample=a.wav group_volume=4 volume=10\n\
             <region> sample=b.wav group_volume=inf",
        );
        assert_eq!(
            inst.set_cc,
            vec![(80, 64), (81, 127), (82, 0), (83, 127), (84, 0)]
        );
        // The header levels add up; within one kind the innermost value wins.
        assert_eq!(inst.regions[0].volume, 10.0 - 6.0 + 2.0 + 4.0);
        assert_eq!(inst.regions[1].volume, 1.0 - 6.0 + 2.0);
        assert!(inst.unsupported.is_empty(), "{:?}", inst.unsupported);
    }

    #[test]
    fn curves_shape_controller_modulation() {
        let inst = parse(
            "<global> pan_oncc10=100 pan_curvecc10=1 amplitude_curvecc7=2\n\
             <region> sample=a.wav amplitude_oncc7=100 amplitude_curvecc7=4 \
             amp_veltrack_oncc73=100 ampeg_release_oncc72=2 ampeg_release_curvecc72=17",
        );
        let r = &inst.regions[0];
        assert_eq!(r.pan_oncc[0].level(0), -1.0);
        assert!(r.pan_oncc[0].level(64).abs() < 0.01);
        assert_eq!(r.pan_oncc[0].level(127), 1.0);
        let half = 64.0 / 127.0;
        // The curve can come first, and the region's replaces the global one.
        assert_eq!(r.amplitude_oncc[0].level(64), half * half);
        // No curve, and a curve the file defines itself: straight line.
        assert_eq!(r.amp_veltrack_oncc, sources(&[(73, 100.0)]));
        assert_eq!(r.release_oncc, sources(&[(72, 2.0)]));
        assert_eq!(r.release_oncc[0].level(64), half);
        assert_eq!(
            inst.unsupported.keys().collect::<Vec<_>>(),
            ["ampeg_release_curvecc72"],
            "a file's own curve is reported"
        );
    }

    #[test]
    fn a_file_that_would_be_silent_opens_its_first_layer() {
        let combo = "<region> sample=r.wav trigger=release\n\
                     <region> sample=a.wav locc91=1 amplitude_oncc91=100\n\
                     <region> sample=b.wav locc92=1 amplitude_oncc92=100";
        let inst = parse(combo);
        assert_eq!(inst.set_cc, vec![(91, 127)]);
        assert!(inst.approximations[0].contains("CC91"), "{inst:?}");
        // Anything the file sets, or can already play, is left alone.
        for untouched in [
            format!("<control> set_cc91=0 set_cc92=0\n{combo}"),
            format!("{combo}\n<region> sample=c.wav hicc91=0"),
            "<region> sample=a.wav locc64=1".to_string(),
            "<region> sample=a.wav locc20=90 hicc20=10".to_string(),
            "<region> sample=a.wav locc1=1 trigger=release".to_string(),
            "<region> sample=a.wav hicc7=0".to_string(),
        ] {
            let inst = parse(&untouched);
            assert!(
                inst.set_cc.iter().all(|&(_, value)| value == 0),
                "{untouched}"
            );
            assert!(inst.approximations.is_empty(), "{untouched}");
        }
        // A layer for another MIDI channel neither counts nor gets opened.
        let inst = parse(
            "<region> sample=a.wav lochan=2 locc21=1\n<region> sample=b.wav lochan=2\n<region> sample=c.wav locc20=1",
        );
        assert_eq!(inst.set_cc, vec![(20, 127)]);
        // The file sets CC91 to 0 on purpose, so CC92 is the one to open.
        let inst = parse(&format!("<control> set_cc91=0\n{combo}"));
        assert_eq!(inst.set_cc, vec![(91, 0), (92, 127)]);
    }

    #[test]
    fn opening_a_silent_file_stays_within_the_work_limits() {
        // Every zone is closed only by its last condition.
        let gates: String = (2..90).map(|cc| format!("locc{cc}=0 ")).collect();
        let text = format!(
            "{}<global> sample=a.wav {gates}locc1=1\n{}",
            "set_cc1=0\n".repeat(200_000),
            "<region>\n".repeat(6_000)
        );
        let started = std::time::Instant::now();
        let inst = parse(&text);
        assert_eq!(inst.regions.len(), 6_000);
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());

        let mut inst = SfzInstrument {
            regions: vec![SfzRegion::default(); 2],
            ..SfzInstrument::default()
        };
        let mut budget = ExpansionBudget::new(0).unwrap();
        assert!(open_a_silent_instrument(&mut inst, &mut budget, &|| true).is_err());
        budget.work = MAX_SFZ_WORK_UNITS;
        assert!(open_a_silent_instrument(&mut inst, &mut budget, &|| false).is_err());
    }
}
