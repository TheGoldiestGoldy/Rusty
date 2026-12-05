<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Rusty Agent Report: 2026-12-02 / Launch 07A built-in effect parameter contract

> **Status:** Implemented bounded foundation slice. This is not completion of Agent 07A.
> **Workspace:** `/home/johnny/Projects/Rustie-wt/07a-param-contract`
> **Agent and date:** Codex, 2026-12-02

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Built-in effect metadata | `crates/daw-core/src/params.rs` | Added `EffectParamInfo`, `ParamUnit`, `ParamTaper`, source-backed lookup/iteration, and normalized conversion while retaining the existing `effect_params` tuple API and all bank indices. | Working in pure core tests |
| Existing parameter listing | `crates/daw-core/src/params.rs` | Made `track_params` derive effect names/ranges/defaults from the richer view, which itself derives from the existing range table and `BuiltinEffect::new`; no second range/default table was added. | Working in pure core tests |
| Contract regressions | `crates/daw-core/src/params.rs` | Locked all ten built-in kinds' existing parameter-index order, uniqueness within a device kind, range/default validity, lookup identity, linear/log/discrete conversions, endpoint behavior and default round trips. | 3 new tests passing |
| Handover | `docs/agent-reports/2026-12-02-launch-07a-builtin-effect-param-contract.md` | Recorded scope, gates, risks and the instrument-contract decision point without editing shared launch ledgers. | Complete |

No UI, engine, plug-in host, `Cargo.lock`, project model, migration, schema or serialized format was changed.

## 2. Current state and real screenshots

This slice is pure core metadata and has no visual change, so no screenshot applies. The observable result is the passing core contract suite described below. The checkout baseline and local `origin/main` both resolve to `5f677372a706b51cc421e22d9d70f7328bbe54c0`, the PR #58 merge commit.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Baseline core | `cargo test -p daw-core --locked` | Before edits: 100 unit + 5 fixture = 105 passed, 0 failed; 1 opt-in fixture test ignored. This initial baseline used installed default Rust 1.100.0. |
| Focused parameter tests | `cargo test -p daw-core --locked params::tests` | 7 passed, 0 failed; 96 unit tests filtered out. Three tests are new. |
| Rust format, pinned CI toolchain | `cargo +1.97.0 fmt --all -- --check` | Passed. |
| Full core tests, pinned CI toolchain | `cargo +1.97.0 test -p daw-core --locked` | After edits: 103 unit + 5 fixture = 108 passed, 0 failed; 1 opt-in fixture test ignored. Doc tests: 0. |
| Core Clippy, pinned CI toolchain | `cargo +1.97.0 clippy -p daw-core --all-targets --locked -- -D warnings` | Passed. |
| Diff whitespace | `git diff --check` | Passed. |
| Full workspace | Not run; the requested checkpoint is core-only. | Not claimed. |
| App/audio/hardware | Not applicable to this pure-core slice and not run. | Not claimed. |

No test was deleted, ignored or weakened. No dependency or lockfile changed.

## 4. Known issues and honest limitations

- This establishes metadata only for the currently supported built-in effects. It does not add automation targets, sequencer dispatch, recording, editing, UI lanes, MIDI learn, master/send targets or playback/export parity. Agent 07A is not complete.
- The richer types/functions are public through `daw_core::params`; root-level re-exports were intentionally not added because this slice was restricted to `params.rs`.
- `effect_param_infos` obtains defaults from `BuiltinEffect::new` to avoid a speculative duplicate default table. As with the pre-existing `track_params` default lookup, constructing that default advances the process-wide effect-UID source; later integration should decide whether a pure no-UID default constructor belongs in the model before making metadata lookup a high-frequency path.
- Compressor key HPF remains a linear 0..=500 Hz contract because the existing UI has a source-specific `0 = OFF`, then 30..=500 snap. No unsupported logarithmic/off-gap behavior was invented.
- Percent metadata describes storage as a 0..=1 fraction; it does not change engine values. Bit depth and downsample remain continuous because that is their current source/UI behavior.
- Full-workspace compilation and cross-crate consumers were not exercised. No audio or hardware behavior was involved.

## 5. What remains: next priorities

### P0 — exact next 07A task

Define the native **instrument** parameter contract in one owner crate before adding any automation target. Acceptance criteria: one stable index/name/range/default/unit/taper definition per supported instrument parameter; current persisted/live indices unchanged; engine and UI consume that single definition; normalized and physical-value conversions have focused tests; no new serialized field.

Concrete source anchors requiring that architectural decision:

- PNO-1/EPN-1/SYN-1/FM-1 route specs at `crates/daw-engine/src/native/mod.rs:133`; defaults are first-preset normalized values at lines 142-171; `NativeParamSpec` at lines 193-204 has names/formatters but no machine-readable physical range, unit or taper. Device tables live in `crates/daw-engine/src/native/mda_piano.rs`, `mda_epiano.rs`, `mda_jx10.rs` and `mda_dx10.rs`.
- LNF-1 already has stable IDs at `crates/daw-engine/src/lnf1.rs:23` and physical range/default specs at lines 103-147, but they are engine-owned while `daw-core` cannot depend on `daw-engine`.
- Drum Rack is pad-scoped rather than a flat device: `crates/daw-engine/src/drum_rack.rs:41` and lines 76-125. Sampler physical limits are applied at `crates/daw-engine/src/sampler.rs:43-90`. These need an explicit index namespace, not guessed flattening.

Recommended narrow follow-up: relocate or define these contracts in `daw-core` and change engine/UI to consume them in one coordinated slice. Do not copy the existing engine tables into a second core table.

### P1 — after the instrument contract

Add the model-level `AutomationTarget::DeviceParam` integration and migration/fixture evidence in the separately authorized 07A scope, preserving current Volume/Pan and plug-in mappings. Sequencer/live dispatch and export parity follow only after that contract is stable.

## 6. Git state and deliverables

- Branch and HEAD: `launch/07a-param-contract` at `5f677372a706b51cc421e22d9d70f7328bbe54c0` before any commit.
- Committed: No. Pushed: No. Merged: No. Installed: No.
- Changed/untracked files: `crates/daw-core/src/params.rs`; `docs/agent-reports/2026-12-02-launch-07a-builtin-effect-param-contract.md`.
- Source diff checkpoint before this report: 243 insertions, 24 deletions in `crates/daw-core/src/params.rs`.
- Exact source patch checkpoint: `git diff --binary -- crates/daw-core/src/params.rs | sha256sum` = `b8833424ac7c9f3674c9d95c3165fd046a02b09350a5a377fbe09403de92ef01`.
- Git metadata is read-only in this managed workspace, so no commit was attempted and the tested working-tree checkpoint is intentionally left for the coordinator.
- Shared ledgers (`PROGRESS.md`, dispatch queue and related launch-plan files) were deliberately not modified while other agents may write them.
- No generated binary, screenshot, project file or audio artifact was produced.
- Secret/privacy check: the diff contains source/tests and this engineering handover only; no credentials, tokens, personal media or project content were added.

## 7. Next-agent handoff

Read `AGENTS.md`, the launch common rules, `agents/07-unified-automation.md`, and this report. Re-run the pinned core commands above before building on the checkpoint. Preserve every explicit effect mapping locked by `effect_parameter_ids_keep_the_existing_stable_mapping`; do not renumber shared slots such as Wet (8) or Release (14). Treat the instrument anchors above as a contract-design task, not evidence that instrument automation exists. Avoid UI/engine work until ownership is coordinated with the pending 01a/03 lanes. Update `AGENTS.md` and broader feature docs only after a material integrated milestone; this bounded metadata slice does not change the user-visible verified state.
