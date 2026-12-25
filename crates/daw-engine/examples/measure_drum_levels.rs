// SPDX-License-Identifier: GPL-3.0-or-later
//! Measures every factory drum voice and the drum kits of the installed
//! content packs, and writes the level file behind `drum_mix`.
//!
//!     cargo run --release -p daw-engine --example measure_drum_levels -- crates/daw-engine/src/drum_levels.json
//!
//! Levels of packs that are not installed here are kept as they were.

use std::collections::BTreeMap;

use daw_core::content::{ContentLibrary, content_root};
use daw_engine::drum_mix::{DrumLevels, DrumRole, HitLevel};
use daw_engine::graph::{Source, StereoFrame};
use daw_engine::loudness::hit_loudness;

const RATE: u32 = 48_000;

type Table = BTreeMap<String, BTreeMap<String, HitLevel>>;

fn level(role: &str, frames: &[StereoFrame]) -> HitLevel {
    let peak = frames.iter().fold(1.0e-6_f32, |peak, f| {
        peak.max(f.left.abs()).max(f.right.abs())
    });
    let tenth = |value: f32| (value * 10.0).round() / 10.0;
    HitLevel {
        role: DrumRole::named(role),
        lufs: tenth(hit_loudness(frames, RATE)),
        peak_db: tenth(20.0 * peak.log10()),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let file = std::env::args()
        .nth(1)
        .ok_or("give the level file to write")?;
    let before: DrumLevels = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut content: Table = before
        .content
        .into_iter()
        .map(|(pack, levels)| (pack, levels.into_iter().collect()))
        .collect();
    let mut factory = Table::new();
    for kit in daw_engine::drum_synth::factory_kits() {
        for (voice, _) in kit.voices {
            let frames = daw_engine::drum_synth::render_factory_voice(kit.name, voice, RATE)
                .ok_or("unknown voice")?;
            factory
                .entry(kit.name.into())
                .or_default()
                .insert((*voice).into(), level(voice, &frames));
        }
    }
    let root = content_root().ok_or("no content folder")?;
    for pack in ContentLibrary::load(&root).packs {
        for pad in pack.manifest.kits.iter().flat_map(|kit| &kit.pads) {
            let path = pack.file(&pad.path).ok_or("unsafe path")?;
            let Source::Samples { frames, .. } = daw_engine::decode_to_source(&path, RATE, 0)?
            else {
                return Err("not a sample".into());
            };
            content
                .entry(pack.manifest.id.clone())
                .or_default()
                .insert(pad.path.clone(), level(&pad.role, &frames));
        }
    }
    let table = BTreeMap::from([("content", content), ("factory", factory)]);
    std::fs::write(&file, serde_json::to_string_pretty(&table)? + "\n")?;
    Ok(())
}
