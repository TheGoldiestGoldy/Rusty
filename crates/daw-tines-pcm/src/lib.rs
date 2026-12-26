// SPDX-License-Identifier: GPL-3.0-or-later
//! The decoded Rusty Tines 73 recordings and nothing else: 150 index pairs
//! followed by 16-bit stereo PCM. jRhodes3d by Jeffrey Learman, CC BY 4.0.
//!
//! Keep code out of this crate. The workspace builds it without optimisation,
//! because optimising a library that embeds this much data needs over 6 GB of
//! compiler memory.

pub static PCM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/tines.pcm"));
