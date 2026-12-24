// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved plug-in state comes out of a project file, so it can hold anything.
//! Decoding it must fail or give a value no larger than what it was given.
use super::*;
use std::cell::RefCell;

#[path = "../../daw-core/tests/support/hostile.rs"]
mod hostile;
use hostile::{damage_bytes, survive};

#[derive(Default)]
struct Table(RefCell<Vec<String>>);

impl UridTable for Table {
    fn map(&self, uri: &str) -> u32 {
        let mut uris = self.0.borrow_mut();
        let at = uris.iter().position(|known| known == uri);
        let at = at.unwrap_or_else(|| {
            uris.push(uri.to_owned());
            uris.len() - 1
        });
        at as u32 + 1
    }

    fn unmap(&self, urid: u32) -> Option<String> {
        self.0
            .borrow()
            .get((urid as usize).checked_sub(1)?)
            .cloned()
    }
}

fn saved() -> Vec<u8> {
    let urids = Table::default();
    let entries = [
        StateEntry {
            key: urids.map("urn:test:gain"),
            type_: urids.map("urn:test:float"),
            flags: 3,
            value: 0.5_f32.to_le_bytes().to_vec(),
        },
        StateEntry {
            key: urids.map("urn:test:mode"),
            type_: urids.map(sys::LV2_ATOM__URID),
            flags: 3,
            value: urids.map("urn:test:hall").to_le_bytes().to_vec(),
        },
    ];
    let files = [("impulse/hall.wav".to_owned(), vec![7_u8; 40])];
    let ports = [("mix".to_owned(), 0.25_f32)];
    encode(&entries, &files, &ports, &urids).unwrap()
}

/// A version 2 blob: raw URIDs, one entry.
fn legacy() -> Vec<u8> {
    let mut bytes = MAGIC_V2.to_vec();
    for word in [1_u32, 11, 12, 3, 4] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes.extend_from_slice(b"data");
    bytes
}

#[test]
fn damaged_lv2_state_is_refused_or_no_larger_than_the_blob() {
    let bases = [saved(), legacy()];
    let whole = decode(&bases[0], &Table::default()).unwrap();
    assert_eq!(
        (whole.entries.len(), whole.files.len(), whole.ports.len()),
        (2, 1, 1)
    );
    assert_eq!(
        decode(&bases[1], &Table::default()).unwrap().entries.len(),
        1
    );
    survive(
        "lv2 state",
        |rng| {
            let mut bytes = bases[rng.below(bases.len())].clone();
            if rng.below(2) == 0 {
                damage_bytes(&mut bytes, rng);
            } else {
                // A lying count or length.
                let lies = [0_u32, 1, 255, 257, 4_096, 4_097, 0x7FFF_FFFF, u32::MAX];
                let at = 4 + rng.below(bytes.len() - 8);
                bytes[at..at + 4].copy_from_slice(&lies[rng.below(lies.len())].to_le_bytes());
            }
            bytes
        },
        |bytes| {
            let Ok(data) = decode(bytes, &Table::default()) else {
                return;
            };
            assert!(data.entries.len() <= MAX_ENTRIES && data.ports.len() <= MAX_ENTRIES);
            assert!(data.files.len() <= MAX_FILES);
            let held: usize = data.entries.iter().map(|e| e.value.len()).sum::<usize>()
                + data
                    .files
                    .iter()
                    .map(|(n, c)| n.len() + c.len())
                    .sum::<usize>()
                + data.ports.iter().map(|(s, _)| s.len()).sum::<usize>();
            assert!(held <= bytes.len(), "{held} from {}", bytes.len());
            for (name, _) in &data.files {
                if let Some(path) = safe_relative(name) {
                    assert!(path.components().all(|c| matches!(c, Component::Normal(_))));
                }
            }
        },
    );
}
