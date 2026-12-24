// SPDX-License-Identifier: GPL-3.0-or-later
//! What the worker reads from the app. The block and editor parsers it shares
//! with `daw-engine` are tested there.
use super::*;

#[path = "../../daw-core/tests/support/hostile.rs"]
mod hostile;
use hostile::{damage_bytes, survive};

#[test]
fn damaged_parameter_packets_are_refused_or_bounded() {
    let mut valid = vec![2];
    for offset in [0, 127] {
        let event = LiveParamEvent {
            offset,
            id: 7,
            value: 0.5,
        };
        valid.extend_from_slice(&event.to_wire());
    }
    survive(
        "parameter packet",
        |rng| {
            let mut bytes = valid.clone();
            damage_bytes(&mut bytes, rng);
            bytes
        },
        |mut bytes| {
            let mut out = Vec::new();
            if read_events(OPCODE_PARAMS, &mut bytes, &mut out).is_ok() {
                assert!(out.len() <= LIVE_PARAM_CAPACITY);
                assert!(out.iter().all(|e| (0.0..=1.0).contains(&e.value)));
            }
        },
    );
}
