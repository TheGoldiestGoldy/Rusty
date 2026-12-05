# Rustie Agent Report: 2026-12-04 / Launch 04 PR A — plug-in worker adoption across edits

> **Status:** Implemented (PR A of brief 04). PRs B (shared-memory IPC) and C (manager, soak, chain UX) are not started.
> **Workspace:** `~/Projects/Rustie-wt/04-plugin-ipc`
> **Agent and date:** OpenCode (GLM), 2026-12-04

## 1. What I implemented

An unchanged plug-in insert no longer respawns its isolated worker when a
structural edit recompiles the graph during Arrangement playback. The running
effect moves into the new graph at the live swap, so the worker process, its
bridge thread, the dry ring and the block epoch continue unchanged.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Adoption identity | `crates/daw-engine/src/live_plugin.rs` | `LivePluginEffect::runtime_key` stamped by the UI before the graph is built; 0 never adopts | Working |
| Adoption move | `crates/daw-engine/src/effects.rs` | `EffectRack::adopt_live_from`: swap matching `Live` boxes by key at adoption; pointer swaps only (audio thread) | Working |
| Swap wiring | `crates/daw-engine/src/graph.rs` | `adopt_state_from` calls `adopt_live_from` for every same-id node pair, independent of `state_key` — a clip edit adopts, a changed bundle/class does not | Working |
| Registry rework | `crates/daw-ui/src/studio.rs`, `studio_live_plugins.rs` | `live_plugin_runtimes` is now keyed by `live_adoption_key` (runtime_key + node id + rate); entries survive compiles; `prepare_live_insert` adopts or spawns; compile hands the previous registry to the build transactionally | Working |
| Adoption plan/verify | `crates/daw-ui/src/studio.rs`, `studio_live_edit.rs` | Only the live-swap path plans adoption; `verify_live_adoptions` (when the swap lands) respawns once via `fx_rebuild_pending` if a bridge died | Working |
| Diagnostics | `studio_live_plugins.rs`, `studio_plugin_render.rs` | Child PID captured per worker; the insert card's worker line gets a WORKER PID hover help | Working |
| Docs | `FEATURE_MATRIX.md`, `AUDIO_ENGINE.md`, `KNOWN_LIMITATIONS.md`, `CHANGELOG.md` | Respawn-on-compile limitation replaced by the adoption description; restart paths still respawn | Done |

Deliberate behaviour notes: between compile and swap the placeholder effect
carries automation key 0, so UI parameter pushes in that ~ms window are
dropped; during the 256-frame crossfade the retired graph contributes silence
for the adopted insert (a ≤5 ms wet fade-in, compared with today's full cut,
re-attack and 512-frame hole). An undo that restores an older state blob keeps
the newer running worker state until the next save re-captures.

## 2. Current state and real measurements

| Measure | main | this PR |
| --- | --- | --- |
| Plug-in restarts per structural edit (live swap, unchanged insert) | 1 every compile | 0 (engine epoch continues; opt-in PID test) |
| Worker block epoch across a swap | restarts at 0 | continues (`last + 1`, engine test) |
| Audio-thread allocation of the adoption swap | n/a | 0 (`rt_no_alloc` case) |

The brief's 512→256 latency target belongs to PR B (shared-memory IPC); PR A
does not change `LIVE_DELAY`.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo +1.97.0 fmt --all -- --check` | Passed |
| Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed, 0 warnings |
| Rust tests | `cargo +1.97.0 test --workspace --locked` | 740 passed / 0 failed / 20 ignored (origin/main baseline measured in a clean worktree: 737 / 0 / 19) |
| rt_no_alloc (release) | `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 39 passed / 0 failed (was 38) |
| Cargo.lock | `git diff --stat -- Cargo.lock` | Unchanged; no new dependencies, notices not regenerated |
| New tests | `graph::live_plugin_adoption_tests::{an_unchanged_plugin_worker_moves_graphs_and_keeps_its_epoch, a_changed_or_unstamped_plugin_does_not_adopt_and_starts_fresh}`, `rt_no_alloc::live_plugin_adoption_swap_fade_and_retirement_do_not_allocate`, `live_clap_tests::twenty_structural_edits_keep_the_running_worker_and_its_pid` (opt-in, `#[ignore]`) | All pass / recorded |
| App launch/UI | Not tested (headless session) | Not tested |
| Audio output | Not tested — owner listening acceptance remains | Not tested |

## 4. Known issues and limitations

- PR A does not address the 512-frame bridge latency, pipes or the sleep-poll
  bridge (PR B), and does not add the manager, soak/crash harness or chain UX
  (PR C).
- The 20-edit PID test requires `/usr/lib/clap/lsp-plugins.clap` +
  `RUSTY_PLUGIN_WORKER` and is ignored in CI by design; the CI-safe tests use
  the in-process bridge.
- A failed compile still leaves the previous registry dropped (same as the
  old `clear()` behaviour); the next successful compile respawns everything.
- Brief 04 declares a dependency on brief 03's child main loop; 03A (#55) is
  open and unmerged. PR A avoids that dependency (it touches the bridge and
  engine, not the child's GUI loop); PR B/C should re-check the 03 state.

## 5. What remains: next priorities

- P0: PR B — per-insert `memfd_create` ring + two `eventfd`s, pipes for
  control only, per-insert `LIVE_DELAY`, slot header validation, soak
  measurements on Johnny's PC.
- P1: PR C — `--plugin-soak`/`--crash-test` harness, plug-in manager,
  MIDI-track effects-after-instrument menu path, drop-between-cards.
- P1: Independent review of the adoption swap (audio-thread safety rule).
- P2: Owner listening: chord keeps ringing across 20 edits; XRUN stays 0.
