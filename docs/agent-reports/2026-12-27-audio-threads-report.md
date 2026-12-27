# Rustie Agent Report: 27 December 2026 / Park render workers between callbacks

> **Status:** Implemented and locally tested. Not pushed or independently approved.
> **Workspace:** `Rusty-wt/rt-threads`
> **Agent and date:** omp coding assistant, 27 December 2026

## 1. What I implemented

| Area | Exact files (under `crates/daw-engine/src/`) | Change |
| --- | --- | --- |
| Worker idle time | `engine.rs`, `parallel.rs` | Park when the callback finishes. Retain the existing policy of waking all workers for every parallel level. |
| Partial priority grants | `parallel.rs`, `realtime.rs` | Keep workers that successfully obtain real-time priority even if other workers are refused. |
| EQ3 tails | `effects.rs` | Clear the filter's decaying state below −400 dBFS when its input is exactly silent. This is safe Rust and behaves the same on the callback and worker threads. |

## 2. Current state and real screenshots

No interface change. Earlier measurements were taken on an adaptive wake policy rejected in review; they do not apply to this change. CPU use and hardware deadline misses were not measured for this candidate.

## 3. Verification

- 14 focused engine integration tests passed: `render_workers`, `parallel_render`, `panic_guard`, `block_ramps`, and `denormals`. The quiet-to-heavy regression met on the first heavy block with two, three and four tracks. The same regression failed under the rejected adaptive scheduler.
- 99 release tests in `rt_no_alloc` passed. Isolated test runs did not change the owner profile.
- Clippy 1.97.0 with `-p daw-engine --all-targets --locked --features test-gates -- -D warnings`, format and source layout passed.
- Real audio hardware, full engine suite on this candidate, and partial-priority grants on a real RTKit session: not tested.

## 4. Known issues and limitations

- This does not change RTKit negotiation or enable multi-core rendering where every worker is refused priority.
- EQ3 is the only denormal-producing path newly covered. The global FP-mode change was removed: Rust does not support changing the floating-point environment across Rust DSP operations. Other effects and third-party plug-ins are not covered by this fix.
- The first review reproduced a first-heavy-block deadline miss under the adaptive wake policy. The candidate no longer changes when workers are dispatched or adds a watchdog thread.

## 5. What remains: next priorities

- Check callback timing on audio hardware. Audit other DSP tails for denormals and validate any cleanup in the state that produces them.
- Verify separate RTKit negotiation and overload handling.

## 6. Git state and deliverables

- Branch `claude/rt-threads`, based on `b3bee19`.
- `CHANGELOG.md`, `docs/AUDIO_ENGINE.md` and `docs/explainer/rusty.html` describe the revised behavior.

## 7. Next-agent handoff

Keep worker dispatch independent of any estimate unless a quiet-to-heavy workload proves deadline parity. `RenderPool::rest` only controls idle spin, not work admission. Do not reintroduce a Rust-wide MXCSR or FPCR guard.
