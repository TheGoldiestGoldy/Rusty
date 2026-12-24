# Rustie Agent Report: 24 December 2026 / Monitor clock drift

> **Status:** Implemented for the one path that still drifted.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/clock-drift`
> **Agent and date:** Claude Code, 24 December 2026

## 1. What I implemented

The standard build has corrected monitor drift since PR #89. `docs/KNOWN_LIMITATIONS.md` still said it did not. The opt-in PipeWire build read its fallback input without correction. That fallback is used when PipeWire is selected but another driver runs, so capture has its own clock.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Fallback monitor | `crates/daw-engine/src/graph.rs`, `crates/daw-ui/src/studio.rs` | Uses the existing `take_clocked` reader | Working with simulated clocks |
| Tests | `crates/daw-engine/src/monitor.rs`, `crates/daw-engine/tests/rt_no_alloc.rs`, `crates/daw-engine/tests/pipewire_duplex.rs` | Drift test, allocation test, changed field type | See section 3 |
| Docs | `docs/KNOWN_LIMITATIONS.md`, `CHANGELOG.md` | Replaced the outdated statement | Done |

## 2. Current state and real screenshots

No visible change. Before the fix the new test reported `-1000 ppm: gap at block 2000`.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Drift | `cargo test -p daw-engine --lib --features native-pipewire monitor::` | Failed before the fix; 3 passed after |
| Allocation | `cargo test -p daw-engine --release --features native-pipewire,rt-guard --test rt_no_alloc` | 94 passed, 1 ignored |
| Clippy | `daw-engine` and `daw-ui`, all targets, with and without `daw-ui/native-pipewire` | Passed |
| Source layout | `python3 scripts/check-source-layout.py` | Passed |
| UI monitor tests | `scripts/test-local.py -p daw-ui -- studio_input_monitor` | Not run: stopped while queued behind other builds |
| Full workspace, release build, app launch | None | Not run |
| Private PipeWire graph | `pipewire_duplex` (ignored by default) | Not run here; CI runs it |
| Audio output | None | Not tested |

## 4. Known issues and limitations

Hardware drift, round-trip latency and sound quality are not tested. The rate change uses linear interpolation, as in the standard build. A PipeWire stream that is active still uses the plain reader, because input and output run in the same callback.

## 5. What remains: next priorities

P2: monitor a real input for an hour with different input and output devices. Accept if delay stays steady and there are no gaps.

## 6. Git state and deliverables

- Branch: `claude/monitor-drift`, pushed as a draft pull request. The pull request shows the head commit.
- Changed files: those in section 1 and this report.
- Secret/privacy checks: read the diff; none found.

## 7. Next-agent handoff

Start with `RecordingMonitor::take_clocked` in `crates/daw-engine/src/monitor.rs`. `docs/explainer/rusty.html` also still says there is no drift correction; it was left alone.
