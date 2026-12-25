# Rustie Agent Report: 2026-12-25 / Queue 02 monitor block size

> **Status:** Implemented. Automated tests only; not heard on hardware.
> **Workspace:** `~/Projects/Rusty-wt/q02-monitor-block`
> **Agent and date:** Claude Sonnet 5.6, 25 December 2026

## 1. What I implemented

The monitor cursor was built from the requested buffer setting. The engine now passes the largest device callback it has noted to each monitor cursor before rendering.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Engine | `crates/daw-engine/src/monitor.rs`, `graph.rs` | Cushion sized from the real device block | Working in tests |
| Tests | `tests/monitor_block.rs`, `tests/rt_no_alloc.rs` | Unequal block sizes, no allocation | Passed |

## 2. Current state and real screenshots

No interface change. Before the fix, with 128 requested and a 1024-frame callback, 768 frames of callback 20 were silent. The test for 2048 requested and a 128-frame callback also failed. Both pass now.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all` | Run |
| New tests | `cargo test -p daw-engine --test monitor_block` | 2 failed before the fix, 2 passed after |
| Focused tests | `python3 scripts/test-local.py -p daw-engine -- monitor` | Passed |
| PipeWire feature | `cargo test -p daw-engine --features native-pipewire --lib -- monitor` | Passed |
| Realtime | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | Passed |
| Clippy | `cargo clippy -p daw-engine --all-targets --locked -- -D warnings` | Passed |
| Layout | `python3 scripts/check-source-layout.py` | Passed |
| Workspace tests, release build | left to the supervisor | Not run |
| App launch/UI | | Not tested |
| Audio output | | Not tested |

## 4. Known issues and limitations

- The noted callback size only grows while a stream is open (after the first callback). If the server lowers its block mid-stream, the monitor keeps the larger cushion until the stream reopens.
- The cushion is still capped for blocks of 2048 frames; larger device blocks were not tested.

## 5. What remains: next priorities

P1: listen to a monitored input on hardware with a device block that differs from the setting.

## 6. Git state and deliverables

- Branch: `claude/q02-monitor-block`, from `origin/main` at 081a7cf. HEAD is the pull request head.
- Committed: Yes. Pushed: Yes.
- Secret/privacy checks: the diff was read; no private data.

## 7. Next-agent handoff

Review `AudioGraph::cover_callback` and `MonitorCursor::cover_callback`.
