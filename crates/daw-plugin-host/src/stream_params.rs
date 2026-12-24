// SPDX-License-Identifier: GPL-3.0-or-later
//! Parameter I/O shared by the CLAP and VST3 stream workers (launch 02).
//! Wire formats are defined in `daw_engine::plugin_params`.
use daw_engine::plugin_params::{
    LIVE_PARAM_CAPACITY, LIVE_PARAM_EVENT_BYTES, LiveParamEvent, OPCODE_PARAMS, PluginParamInfo,
    PluginParamValue, STATUS_PARAMS, encode_param_list, encode_param_report,
};
use std::collections::HashMap;
use std::io::{Read, Write};

/// Read the parameter packet that follows a block when the opcode asks.
pub fn read_events(
    opcode: u8,
    input: &mut impl Read,
    out: &mut Vec<LiveParamEvent>,
) -> Result<(), String> {
    out.clear();
    if opcode & OPCODE_PARAMS == 0 {
        return Ok(());
    }
    let mut count = [0_u8; 1];
    input
        .read_exact(&mut count)
        .map_err(|e| format!("Read parameter count: {e}"))?;
    let count = usize::from(count[0]);
    if count > LIVE_PARAM_CAPACITY {
        return Err("Invalid parameter event count".into());
    }
    let mut event = [0_u8; LIVE_PARAM_EVENT_BYTES];
    for _ in 0..count {
        input
            .read_exact(&mut event)
            .map_err(|e| format!("Read parameter event: {e}"))?;
        out.push(LiveParamEvent::from_wire(&event)?);
    }
    Ok(())
}

/// Send the parameter list after readiness: `len:u32` + payload.
pub fn write_list(
    output: &mut impl Write,
    params: &[(PluginParamInfo, PluginParamValue)],
) -> Result<(), String> {
    let payload = encode_param_list(params);
    output
        .write_all(&(payload.len() as u32).to_le_bytes())
        .and_then(|()| output.write_all(&payload))
        .and_then(|()| output.flush())
        .map_err(|e| format!("Write parameter list: {e}"))
}

/// Encode a value report for the status trailer, or `None` when empty.
pub fn report_bytes(report: &[PluginParamValue]) -> Option<Vec<u8>> {
    if report.is_empty() {
        return None;
    }
    let payload = encode_param_report(report);
    let mut bytes = Vec::with_capacity(4 + payload.len());
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&payload);
    Some(bytes)
}

pub const STATUS: u8 = STATUS_PARAMS;

/// What the worker last told the parent, so reports only carry changes.
#[derive(Default)]
pub struct Reported {
    values: HashMap<u32, f64>,
}

impl Reported {
    pub fn remember(&mut self, id: u32, value: f64) {
        self.values.insert(id, value);
    }

    /// Whether `value` differs from what was last reported for `id`.
    pub fn changed(&self, id: u32, value: f64) -> bool {
        self.values.get(&id).is_none_or(|old| *old != value)
    }
}

#[cfg(test)]
#[path = "stream_params_hostile_tests.rs"]
mod hostile_tests;
