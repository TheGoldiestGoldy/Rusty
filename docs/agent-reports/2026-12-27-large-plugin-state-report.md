# Rustie Agent Report: 27 December 2026 / Save large plug-in states

> **Status:** Implemented and locally tested. Draft PR #419; hosted checks and merge pending.
> **Workspace:** `Rusty-wt/plugin-state`
> **Agent and date:** omp coding assistant, 27 December 2026

## 1. What I implemented

| Area | Exact files | Change |
| --- | --- | --- |
| Project and undo | `crates/daw-core/src/{plugin_state,snapshot}.rs` | Raise the per-plug-in limit from 256 KiB to 16 MiB. Share unchanged state text across project snapshots; count rack states toward the undo memory limit. |
| Worker transfer | `crates/daw-engine/src/{live_plugin,live_shm,plugin_state_parts}.rs`, `crates/daw-plugin-host/src/{clap_stream,lv2_stream,vst3_stream,worker_link}.rs`, `crates/daw-ui/src/studio_live_plugins.rs` | Send at most 256 KiB per worker reply. Reject invalid lengths and incomplete frames. |
| Save result | `crates/daw-ui/src/{studio,studio_persistence,studio_plugin_start}.rs` | Keep the prior state, name the plug-in, and leave the project unsaved on capture failure. A CLAP plug-in without native state keeps its host-side parameter values. |

## 2. Current state and real screenshots

The existing save-error surface now names the plug-in. It was checked by reading the app's save result in tests, not in the running desktop app. No new UI control or layout.

## 3. Verification

- Before implementation: three focused regressions failed as intended on the 256 KiB build: maximum size, undo accounting for racks, and a dead plug-in incorrectly clearing unsaved state.
- After implementation: 156 isolated project and app cases and four engine protocol cases passed. The CLAP fixture moved the maximum-size state while audio stayed wet on shared-memory and pipe transports. It verifies audio and state correctness, not a hardware deadline.
- Private review found three gaps. Saving after Stop could miss a parked plug-in's current state; a missing continuation could block later captures; and the LV2 writer could exceed its own reader's count limits. Those regressions failed before the repairs. A second review exposed an over-broad timeout that could stop a plug-in whose state save was slow but whose audio bridge still worked. Its regression failed before repair and now verifies two separate requests to the same worker. The final focused run passed 104 app and worker cases; profile fingerprints did not change.
- The hosted app job found a fixture teardown error and a stale VST3 protocol consumer. Both stopped-CLAP cases passed locally in sequence with their shared gate removed at exit. The VST3 harness now uses version 6 and reassembles multipart state, then verifies every byte on restore. In isolated Xvfb, all eight combinations of component layout, effect/instrument and pipe/shared memory passed, with no late or substituted PCM replies during the gated editor and save cases.
- Scoped Clippy with `--all-targets --locked -- -D warnings`, Rust formatting, source layout and licensing all passed.
- Not tested: running desktop app, real audio hardware, large states from third-party plug-ins, or end-to-end LV2 state above 256 KiB.

## 4. Known issues and limitations

- The existing device-preset limit is unchanged. The new limit is for project files.
- The JSON schema is unchanged. Older versions can open the project but cannot restore plug-in states they consider too large.
- The save still waits on the plug-in. If the caller times out, it reports failure and keeps the previous state. The same worker can finish its late reply and take the next request. Once the first part is sent, missing data or a missing continuation breaks framing and retires the bridge.

## 5. What remains: next priorities

- Private review of the exact candidate and hosted checks before merging.
- Verify save and restore with third-party plug-ins; measure their save latency and peak memory during project open.

## 6. Git state and deliverables

- Branch `claude/plugin-state`, based on `claude/save-safety` at `11b919e` (PR #416).
- `CHANGELOG.md`, `docs/FEATURE_MATRIX.md`, `docs/LV2_HOSTING.md` and this report describe the new behavior.

## 7. Next-agent handoff

Keep the worker executable and app on the same wire version (6). Keep the 16 MiB acceptance limit separate from the 256 KiB per-reply limit. Use the isolated runner for app tests.
