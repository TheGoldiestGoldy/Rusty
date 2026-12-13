// SPDX-License-Identifier: GPL-3.0-or-later
//! Agent 370 dynamics kernels: GATE, TRANSIENT, GLUE, MULTIBAND and DE-ESS.
//!
//! Original, dependency-free DSP written for Rusty. The contract these
//! kernels implement is `docs/agent-reports/2026-12-13-370-dsp-contract.md`.
//!
//! Integration status: **kernel only**. Nothing in the engine references
//! this module yet; `effects.rs`, the parameter registry and the saved
//! model are owner-gated (contract section 5). The kernels take plain,
//! already-smoothed per-sample control values so the engine's existing
//! `AutomatedLinear` ramps keep owning manual glides and automation, and
//! an external key arrives as the level `KeyPath::condition` already
//! produces, so there is no second key router.
//!
//! Callback rules: only `new` allocates (the GATE lookahead line).
//! `process*`, `reset` and the meters are allocation-, lock- and
//! panic-free and O(1) per frame.

pub mod common;
pub mod gate;
pub mod glue;
pub mod multiband;
pub mod transient;

pub use common::Frame;

#[cfg(test)]
pub(crate) mod test_support;
