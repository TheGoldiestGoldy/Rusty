<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: LNF-1 parameter contract checkpoint

## What I implemented

Moved the existing LNF-1 parameter IDs, keys, names, bounds, defaults and steps unchanged from `daw-engine::lnf1` to `daw-core::lnf1_params`. The engine re-exports the same public names, so its rendering and parameter storage, and existing engine consumers, use the same definition. The LNF-1 editor uses the shared normalized conversion. `track_params` now exposes LNF-1's actual stored physical ranges and defaults instead of the prior generic 0–1 ranges and 0.5 defaults. Added unit/taper metadata and conversion, and regression tests for existing ID ordering, ranges and defaults. No serialized project field or schema changed.

The inherited effect metadata checkpoint remains in this worktree. Its metadata lookup now uses the same constructor defaults without allocating a new effect UID. This is metadata groundwork, not a user-facing automation feature.

## Verification

- Pinned Rust 1.97.0 core and engine tests passed before the final UID correction: core 105 unit + 5 fixture passed (1 ignored); engine unit 189 passed (1 ignored), plus engine integration tests including 37 debug allocation checks; all completed successfully.
- `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings`: passed.
- `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc`: 37 passed, 0 failed.
- `cargo +1.97.0 test --workspace --locked`: 673 passed, 0 failed, 16 ignored across 22 suites.
- `cargo +1.97.0 fmt --all -- --check` and `git diff --check`: passed.
- No physical listening, control interaction, export parity for new automation, or full 07A acceptance claimed.

## Limitations and remaining work

This does not complete 07A or 07. The mda native device metadata remains engine-owned; sampler, drum rack and multisampler contracts need a single authoritative stable index scheme. No `DeviceParam`, send or master automation targets, sequencer dispatch, lane UI, automation recording, or new serialization has been implemented. Existing plugin/mixer automation behavior is unchanged. Before adding saved targets, coordinate schema compatibility and preserve the owner format-merge gate. New realtime paths require release `rt_no_alloc`, export parity and seek/loop chase tests.

## Git and handoff

Worktree `/home/johnny/Projects/Rustie-wt/07a-param-contract`, branch `launch/07a-param-contract`, based on `5f677372a706b51cc421e22d9d70f7328bbe54c0`; the existing effect contract was inherited. See Git status and coordinator handoff for commit and final checks. Suggested next slice: move mda specifications/preset defaults into a single core-owned contract while preserving formatting, parameter ordering and preset identity, and make engine/UI use that definition; do not copy tables or invent physical ranges. Then define sampler and pad-scoped identities based on their existing atomic cell order, before wiring any saved targets.
