# Rustie Agent Report: 2026-12-25 / three unreliable tests

> **Status:** Implemented. Test-only changes.
> **Workspace:** `~/Projects/Rusty-wt/flaky-more`
> **Agent and date:** Claude Code (Sonnet 5.6), 2026-12-25

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| VST3 editor check, attach timeout | `crates/daw-plugin-host/tests/vst3_editor_playback.py` | Holds one X client for the whole run. Each editor window has its own connection, so a bare `xvfb-run` server reset after every close and could refuse the next open (notice `EDITOR_FAILED`, `NoDisplay`), which the file wait never read. | Working |
| Same, format timeout | same | Keeps sending blocks while waiting. A routine report can be in flight, and the worker requests the next only after a later block collects it. | Working |
| Same, editor reopen timeouts | same | Accepts the "editor open" notice from the block that sent the command; the check used to drop it. Three waits. | Working |
| Paint cost limit | `crates/daw-ui/src/studio_mastering_ui_tests.rs` | Times thread CPU instead of wall clock. Limit unchanged (1 ms). | Working |
| Timeline ramp cost limit | `crates/daw-engine/tests/modulation_timeline_rt.rs` | Same. Limit unchanged (10 us per frame). | Working |

No product bug was found: a desktop X server always has other clients, and Rusty sends blocks continuously.

## 2. Current state and real screenshots

Test-only; measurements below.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | focused only, below | Full suite not run |
| Clippy | `-p daw-ui -p daw-engine --all-targets -- -D warnings` | Passed |
| Release | not needed | Not run |
| App launch/UI | not needed | Not tested |
| Audio output | not needed | Not tested |
| Regression, VST3 before | `check_case` loop, DualComponent effect, 24 busy loops on 16 cores | Attach, format and reopen timeouts in most runs |
| Regression, VST3 after | same, 8 shared and 8 pipe runs | 16 of 16 passed |
| VST3 full script | both fixtures, pipe and `--shared`, no added load | Passed |
| Paint before / after | 90 busy loops and the test pinned to one CPU, 6 runs | 6 failed (1.6 to 7.5 ms) / 6 passed (under 50 us) |
| Ramp before / after | debug build under busy loops | 3 of 4 failed (13 to 19 us) / 6 of 6 passed (5.6 us) |
| Source layout | `python3 scripts/check-source-layout.py` | Passed |

## 4. Known issues and limitations

- The mastering test was not seen failing in a full `daw-ui` run here (3 runs, it passed). The timing assertion is the cause reproduced under load; the original failure message was not available.
- CPU time does not count time a call spends blocked. These are cost limits; `rt_no_alloc` covers callback allocation.
- Under heavy artificial load the VST3 script has other real-time limits (late block counts, 2 s waits) that could still fail. One bare `AssertionError` seen once in an earlier pipe run was not traced.
- The ramp limit has less headroom in a debug build (5.6 us of 10 us under load).

## 5. What remains: next priorities

P2: watch CI for further VST3 editor timeouts.

## 6. Git state and deliverables

- Branch and HEAD: `claude/flaky-more`, see the pull request
- Committed: Yes. Pushed: Yes.
- Changed/untracked files: the three tests and this report
- New artifacts/screenshots: none
- Secret/privacy checks: diff read; no private data

## 7. Next-agent handoff

To reproduce the display race, run the VST3 script without `hold_display()` while the processors are busy.
