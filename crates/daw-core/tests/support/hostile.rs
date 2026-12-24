// SPDX-License-Identifier: GPL-3.0-or-later
//! The seeded damage shared by every hostile-input test. Other crates include
//! this file with `#[path]`, so there is one generator. A case depends only on
//! its seed, so a failure prints what repeats it.
//!
//! - `RUSTY_HOSTILE_CASES`: cases per loader (default 1,500).
//! - `RUSTY_HOSTILE_BASE_SEED`: first seed of a run, to search new ground.
//! - `RUSTY_HOSTILE_SEED`: run this one case only.
#![allow(dead_code)] // Each includer uses the part it needs.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|text| text.parse().ok())
}

pub struct Rng(pub u64);

impl Rng {
    pub fn below(&mut self, limit: usize) -> usize {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % limit.max(1) as u64) as usize
    }
}

pub fn damage_bytes(bytes: &mut Vec<u8>, rng: &mut Rng) {
    for _ in 0..=rng.below(6) {
        if bytes.is_empty() {
            return;
        }
        let at = rng.below(bytes.len());
        match rng.below(6) {
            0 => bytes[at] = rng.below(256) as u8,
            1 => bytes[at] ^= 1 << rng.below(8),
            2 => bytes[at] = 0xFF,
            3 => bytes.truncate(at),
            4 => {
                let end = (at + rng.below(64)).min(bytes.len());
                let part = bytes[at..end].to_vec();
                bytes.splice(at..at, part);
            }
            _ => {
                let end = (at + 4).min(bytes.len());
                bytes[at..end].fill([0x00, 0x7F, 0xFF][rng.below(3)]);
            }
        }
    }
}

/// [`survive`] for a slow loader: one case for every `share` of the others.
pub fn survive_every(
    share: u64,
    name: &str,
    mut inputs: impl FnMut(&mut Rng) -> Vec<u8>,
    mut load: impl FnMut(&[u8]),
) {
    let count = (number("RUSTY_HOSTILE_CASES").unwrap_or(1_500) / share).max(1);
    let base = number("RUSTY_HOSTILE_BASE_SEED").unwrap_or(0);
    let seeds = match number("RUSTY_HOSTILE_SEED") {
        Some(seed) => seed..seed.saturating_add(1),
        None => base..base.saturating_add(count),
    };
    eprintln!("hostile {name}: seeds {}..{}", seeds.start, seeds.end);
    let mut failures = Vec::new();
    for seed in seeds {
        let input = inputs(&mut Rng(seed));
        let started = Instant::now();
        let result = catch_unwind(AssertUnwindSafe(|| load(&input)));
        if result.is_err() {
            failures.push(format!("{name}: seed {seed} panicked"));
        }
        if started.elapsed() > Duration::from_secs(5) {
            failures.push(format!("{name}: seed {seed} took {:?}", started.elapsed()));
        }
        if failures.len() == 5 {
            break;
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Run `load` on every damaged input and report the first panic or stall.
pub fn survive(name: &str, inputs: impl FnMut(&mut Rng) -> Vec<u8>, load: impl FnMut(&[u8])) {
    survive_every(1, name, inputs, load);
}
