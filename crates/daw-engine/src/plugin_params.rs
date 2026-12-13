// SPDX-License-Identifier: GPL-3.0-or-later
//! Plug-in parameters across the isolated worker boundary (launch 02).
//!
//! Every value that crosses between Rusty and a CLAP/VST3 worker is
//! *normalized* (0..=1). The worker maps it to the plug-in's own range
//! (CLAP plain values; VST3 is already normalized), so automation lanes,
//! knobs and saved points never depend on a range the project cannot know
//! before the plug-in has loaded.
//!
//! Wire formats (little-endian), shared by the parent bridge and the child:
//! - parameter list, once after readiness: `len:u32` + list payload
//!   (`count:u32`, then per parameter `id:u32 flags:u32 steps:u32 min:f64
//!   max:f64 default:f64 value:f64 name:str16 module:str16 text:str8`);
//! - parent → child events, when opcode bit [`OPCODE_PARAMS`] is set:
//!   `count:u8` + `count` x (`offset:u8 id:u32 value:f64`);
//! - child → parent value reports, when status bit [`STATUS_PARAMS`] is set:
//!   `len:u32` + (`count:u16`, then per value `id:u32 value:f64 text:str8`).
use std::collections::HashMap;

/// Most parameter events one 128-frame block carries to the worker.
pub const LIVE_PARAM_CAPACITY: usize = 64;
pub const LIVE_PARAM_EVENT_BYTES: usize = 13;
pub const LIVE_PARAM_PACKET_BYTES: usize = 1 + LIVE_PARAM_CAPACITY * LIVE_PARAM_EVENT_BYTES;
/// Opcode bit: a parameter event packet follows the block's audio/MIDI.
pub const OPCODE_PARAMS: u8 = 2;
/// Opcode bit: report every parameter whose value changed since last report.
pub const OPCODE_REFRESH: u8 = 4;
/// Status bit: a value report follows the block's audio/state.
/// A replacement parameter list precedes state, value reports and notices.
pub const STATUS_PARAM_LIST: u8 = 64;
pub const SHM_PARAM_LIST: u32 = 32;

pub const STATUS_PARAMS: u8 = 4;
/// Bounds for untrusted lengths read from a worker.
pub const MAX_PARAM_LIST_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_PARAM_REPORT_BYTES: usize = 1024 * 1024;
const MAX_TEXT: usize = 63;

pub mod flags {
    pub const AUTOMATABLE: u32 = 1;
    pub const STEPPED: u32 = 2;
    pub const HIDDEN: u32 = 4;
    pub const READ_ONLY: u32 = 8;
    pub const BYPASS: u32 = 16;
}

/// One sample-stamped parameter change inside a live block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiveParamEvent {
    pub offset: u8,
    pub id: u32,
    /// Normalized 0..=1.
    pub value: f64,
}

impl LiveParamEvent {
    pub fn to_wire(self) -> [u8; LIVE_PARAM_EVENT_BYTES] {
        let mut out = [0; LIVE_PARAM_EVENT_BYTES];
        out[0] = self.offset;
        out[1..5].copy_from_slice(&self.id.to_le_bytes());
        out[5..13].copy_from_slice(&self.value.to_le_bytes());
        out
    }

    pub fn from_wire(bytes: &[u8; LIVE_PARAM_EVENT_BYTES]) -> Result<Self, &'static str> {
        let offset = bytes[0];
        let id = u32::from_le_bytes(bytes[1..5].try_into().expect("four bytes"));
        let value = f64::from_le_bytes(bytes[5..13].try_into().expect("eight bytes"));
        if usize::from(offset) >= crate::live_plugin::LIVE_BLOCK || !value.is_finite() {
            return Err("Invalid live parameter event");
        }
        Ok(Self {
            offset,
            id,
            value: value.clamp(0.0, 1.0),
        })
    }
}

/// Write `events` as a parameter packet (count + events) into `out`.
/// Returns the number of bytes written.
pub fn encode_param_events(events: &[LiveParamEvent], out: &mut [u8]) -> usize {
    let count = events.len().min(LIVE_PARAM_CAPACITY);
    out[0] = count as u8;
    for (index, event) in events.iter().take(count).enumerate() {
        let at = 1 + index * LIVE_PARAM_EVENT_BYTES;
        out[at..at + LIVE_PARAM_EVENT_BYTES].copy_from_slice(&event.to_wire());
    }
    1 + count * LIVE_PARAM_EVENT_BYTES
}

/// A plug-in parameter as the worker reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginParamInfo {
    pub id: u32,
    pub name: String,
    /// Group path the plug-in puts the parameter in ("" when none).
    pub module: String,
    /// The plug-in's own range and default (CLAP plain values; 0..1 for VST3).
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub flags: u32,
    /// Discrete steps between min and max; 0 for a continuous parameter.
    pub steps: u32,
}

impl PluginParamInfo {
    pub fn automatable(&self) -> bool {
        self.flags & flags::AUTOMATABLE != 0 && self.flags & flags::READ_ONLY == 0
    }
    pub fn hidden(&self) -> bool {
        self.flags & flags::HIDDEN != 0
    }
    pub fn read_only(&self) -> bool {
        self.flags & flags::READ_ONLY != 0
    }
    pub fn stepped(&self) -> bool {
        self.flags & flags::STEPPED != 0 || self.steps > 0
    }

    /// Plain value for a normalized one, snapped to a step when stepped.
    pub fn to_plain(&self, normalized: f64) -> f64 {
        let normalized = if normalized.is_finite() {
            normalized.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let span = self.max - self.min;
        if !span.is_finite() || span <= 0.0 {
            return self.min;
        }
        if self.steps > 0 {
            let steps = f64::from(self.steps);
            self.min + (normalized * steps).round() / steps * span
        } else if self.stepped() {
            (self.min + normalized * span)
                .round()
                .clamp(self.min, self.max)
        } else {
            self.min + normalized * span
        }
    }

    /// Normalized value for a plain one.
    pub fn to_normalized(&self, plain: f64) -> f64 {
        let span = self.max - self.min;
        if !plain.is_finite() || !span.is_finite() || span <= 0.0 {
            return 0.0;
        }
        ((plain - self.min) / span).clamp(0.0, 1.0)
    }

    pub fn default_normalized(&self) -> f64 {
        self.to_normalized(self.default)
    }
}

/// One row of a parameter list or value report: identity, normalized value
/// and the plug-in's own text for it.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginParamValue {
    pub id: u32,
    pub value: f64,
    pub text: String,
}

fn put_str(out: &mut Vec<u8>, text: &str, max: usize, wide: bool) {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    if wide {
        out.extend_from_slice(&(end as u16).to_le_bytes());
    } else {
        out.push(end as u8);
    }
    out.extend_from_slice(&text.as_bytes()[..end]);
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], &'static str> {
        let end = self
            .at
            .checked_add(count)
            .ok_or("Truncated parameter data")?;
        let slice = self
            .bytes
            .get(self.at..end)
            .ok_or("Truncated parameter data")?;
        self.at = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8, &'static str> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, &'static str> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("two")))
    }
    fn u32(&mut self) -> Result<u32, &'static str> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("four")))
    }
    fn f64(&mut self) -> Result<f64, &'static str> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().expect("eight")))
    }
    fn text(&mut self, wide: bool) -> Result<String, &'static str> {
        let len = if wide {
            usize::from(self.u16()?)
        } else {
            usize::from(self.u8()?)
        };
        Ok(String::from_utf8_lossy(self.take(len)?).into_owned())
    }
}

/// Encode a parameter list payload (without the outer length).
pub fn encode_param_list(params: &[(PluginParamInfo, PluginParamValue)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + params.len() * 96);
    out.extend_from_slice(&(params.len() as u32).to_le_bytes());
    for (info, value) in params {
        out.extend_from_slice(&info.id.to_le_bytes());
        out.extend_from_slice(&info.flags.to_le_bytes());
        out.extend_from_slice(&info.steps.to_le_bytes());
        for number in [info.min, info.max, info.default, value.value] {
            out.extend_from_slice(&number.to_le_bytes());
        }
        put_str(&mut out, &info.name, 255, true);
        put_str(&mut out, &info.module, 1024, true);
        put_str(&mut out, &value.text, MAX_TEXT, false);
    }
    out
}

pub fn decode_param_list(
    bytes: &[u8],
) -> Result<Vec<(PluginParamInfo, PluginParamValue)>, &'static str> {
    let mut reader = Reader { bytes, at: 0 };
    let count = reader.u32()? as usize;
    // Each entry takes at least 49 bytes; reject counts the payload cannot hold.
    if count > bytes.len() / 49 + 1 {
        return Err("Invalid parameter count");
    }
    let mut params = Vec::with_capacity(count);
    for _ in 0..count {
        let id = reader.u32()?;
        let flags = reader.u32()?;
        let steps = reader.u32()?;
        let min = reader.f64()?;
        let max = reader.f64()?;
        let default = reader.f64()?;
        let value = reader.f64()?;
        let name = reader.text(true)?;
        let module = reader.text(true)?;
        let text = reader.text(false)?;
        let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
        params.push((
            PluginParamInfo {
                id,
                name,
                module,
                min: finite(min),
                max: finite(max),
                default: finite(default),
                flags,
                steps,
            },
            PluginParamValue {
                id,
                value: finite(value).clamp(0.0, 1.0),
                text,
            },
        ));
    }
    Ok(params)
}

/// Encode a value report payload (without the outer length).
pub fn encode_param_report(values: &[PluginParamValue]) -> Vec<u8> {
    let count = values.len().min(usize::from(u16::MAX));
    let mut out = Vec::with_capacity(2 + count * 24);
    out.extend_from_slice(&(count as u16).to_le_bytes());
    for value in values.iter().take(count) {
        out.extend_from_slice(&value.id.to_le_bytes());
        out.extend_from_slice(&value.value.to_le_bytes());
        put_str(&mut out, &value.text, MAX_TEXT, false);
    }
    out
}

pub fn decode_param_report(bytes: &[u8]) -> Result<Vec<PluginParamValue>, &'static str> {
    let mut reader = Reader { bytes, at: 0 };
    let count = usize::from(reader.u16()?);
    let mut values = Vec::with_capacity(count.min(bytes.len() / 13 + 1));
    for _ in 0..count {
        let id = reader.u32()?;
        let value = reader.f64()?;
        let text = reader.text(false)?;
        values.push(PluginParamValue {
            id,
            value: if value.is_finite() {
                value.clamp(0.0, 1.0)
            } else {
                0.0
            },
            text,
        });
    }
    Ok(values)
}

/// One parameter as the UI shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginParam {
    pub info: PluginParamInfo,
    /// Normalized 0..=1.
    pub value: f64,
    pub text: String,
}

/// UI-side table of one running insert's parameters. Lives behind the
/// control handle's mutex; the audio callback never touches it.
#[derive(Clone, Debug, Default)]
pub struct PluginParamTable {
    pub params: Vec<PluginParam>,
    index: HashMap<u32, usize>,
    /// True once the worker reported its list (possibly empty).
    pub loaded: bool,
    /// Bumped on every change so a UI can tell it needs to repaint.
    pub revision: u64,
    /// A value moved since the last native-state capture.
    pub dirty: bool,
}

impl PluginParamTable {
    pub fn load(&mut self, list: Vec<(PluginParamInfo, PluginParamValue)>) {
        self.params = list
            .into_iter()
            .map(|(info, value)| PluginParam {
                info,
                value: value.value,
                text: value.text,
            })
            .collect();
        self.index = self
            .params
            .iter()
            .enumerate()
            .map(|(at, param)| (param.info.id, at))
            .collect();
        self.loaded = true;
        self.revision += 1;
    }

    pub fn get(&self, id: u32) -> Option<&PluginParam> {
        self.index.get(&id).map(|&at| &self.params[at])
    }

    /// Apply a value report from the worker. Returns whether anything changed.
    pub fn apply_report(&mut self, report: &[PluginParamValue]) -> bool {
        let mut changed = false;
        for value in report {
            if let Some(&at) = self.index.get(&value.id) {
                let param = &mut self.params[at];
                if param.value != value.value {
                    // The echo of a value Rusty set is not a new move.
                    self.dirty = true;
                }
                if param.value != value.value || param.text != value.text {
                    param.value = value.value;
                    param.text.clone_from(&value.text);
                    changed = true;
                }
            }
        }
        if changed {
            self.revision += 1;
        }
        changed
    }

    /// A value Rusty set; the worker's report brings the text.
    pub fn set_local(&mut self, id: u32, value: f64) {
        if let Some(&at) = self.index.get(&id) {
            self.params[at].value = value.clamp(0.0, 1.0);
            self.revision += 1;
            self.dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(id: u32, min: f64, max: f64, steps: u32) -> PluginParamInfo {
        PluginParamInfo {
            id,
            name: format!("P{id}"),
            module: "Osc/1".into(),
            min,
            max,
            default: min,
            flags: flags::AUTOMATABLE | if steps > 0 { flags::STEPPED } else { 0 },
            steps,
        }
    }

    #[test]
    fn list_and_report_round_trip_and_reject_truncation() {
        let list = vec![
            (
                info(3, -24.0, 24.0, 0),
                PluginParamValue {
                    id: 3,
                    value: 0.25,
                    text: "-12.0 dB".into(),
                },
            ),
            (
                info(9, 0.0, 4.0, 4),
                PluginParamValue {
                    id: 9,
                    value: 0.5,
                    text: "Saw".into(),
                },
            ),
        ];
        let bytes = encode_param_list(&list);
        assert_eq!(decode_param_list(&bytes).unwrap(), list);
        assert!(decode_param_list(&bytes[..bytes.len() - 1]).is_err());

        let report = vec![PluginParamValue {
            id: 9,
            value: 1.0,
            text: "Noise".repeat(30),
        }];
        let decoded = decode_param_report(&encode_param_report(&report)).unwrap();
        assert_eq!(decoded[0].value, 1.0);
        assert_eq!(decoded[0].text.len(), MAX_TEXT, "text is bounded");
    }

    #[test]
    fn normalized_values_map_to_plain_ranges_and_steps() {
        let cont = info(1, -24.0, 24.0, 0);
        assert_eq!(cont.to_plain(0.5), 0.0);
        assert_eq!(cont.to_normalized(12.0), 0.75);
        assert_eq!(cont.to_plain(f64::NAN), -24.0);
        let stepped = info(2, 0.0, 4.0, 4);
        assert_eq!(stepped.to_plain(0.6), 2.0);
        assert_eq!(stepped.to_plain(0.63), 3.0);
        // VST3: normalized range with a step count.
        let list = PluginParamInfo {
            min: 0.0,
            max: 1.0,
            ..info(4, 0.0, 0.0, 2)
        };
        assert_eq!(list.to_plain(0.3), 0.5);
        let flat = info(3, 1.0, 1.0, 0);
        assert_eq!(flat.to_normalized(1.0), 0.0);
    }

    #[test]
    fn event_wire_round_trips_and_rejects_bad_offsets() {
        let event = LiveParamEvent {
            offset: 77,
            id: 0xDEAD_BEEF,
            value: 0.125,
        };
        assert_eq!(LiveParamEvent::from_wire(&event.to_wire()).unwrap(), event);
        let mut bad = event.to_wire();
        bad[0] = 200;
        assert!(LiveParamEvent::from_wire(&bad).is_err());
    }

    #[test]
    fn table_reports_change_and_mark_dirty() {
        let mut table = PluginParamTable::default();
        table.load(vec![(
            info(5, 0.0, 1.0, 0),
            PluginParamValue {
                id: 5,
                value: 0.0,
                text: "0".into(),
            },
        )]);
        assert!(!table.dirty);
        assert!(!table.apply_report(&[PluginParamValue {
            id: 5,
            value: 0.0,
            text: "0".into()
        }]));
        assert!(table.apply_report(&[PluginParamValue {
            id: 5,
            value: 0.5,
            text: "half".into()
        }]));
        assert!(table.dirty);
        assert_eq!(table.get(5).unwrap().text, "half");
    }
}
