# Rustie Agent Report: 27 December 2026 / Save large plug-in states

> **Status:** Implemented and locally tested. Not pushed or independently reviewed.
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
- Private review found three gaps. Saving after Stop could miss a parked plug-in's current state; a missing continuation could block later captures; and the LV2 writer could exceed its own reader's count limits. The three regressions failed before those repairs. After repair, 103 focused app and worker cases passed. Profile fingerprints did not change.
- Scoped Clippy with `--all-targets --locked -- -D warnings`, Rust formatting, source layout and licensing all passed.
- Not tested: running desktop app, real audio hardware, third-party plug-ins with large states, large-state transfer through real VST3 and LV2 plug-ins.

## 4. Known issues and limitations

- The existing device-preset limit is unchanged. The new limit is for project files.
- The JSON schema is unchanged. Older versions can open the project but cannot restore plug-in states they consider too large.
- The state still waits on the plug-in's response; a timeout reports failure rather than dropping the previous state.

## 5. What remains: next priorities

- Private review of the exact candidate and hosted checks before merging.
- Verify save and restore with third-party plug-ins; measure their save latency and peak memory during project open.

## 6. Git state and deliverables

- Branch `claude/plugin-state`, based on `claude/save-safety` at `11b919e` (PR #416).
- `CHANGELOG.md`, `docs/FEATURE_MATRIX.md`, `docs/LV2_HOSTING.md` and this report describe the new behavior.

## 7. Next-agent handoff

Keep the worker executable and app on the same wire version (6). Keep the 16 MiB acceptance limit separate from the 256 KiB per-reply limit. Use the isolated runner for app tests.
