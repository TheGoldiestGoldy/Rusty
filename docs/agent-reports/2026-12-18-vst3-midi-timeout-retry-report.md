# Rustie Agent Report: 2026-12-18 / VST3 MIDI timeout handling

> **Status:** Partial — implementation and regression tests were added; execution and commit were blocked because the shell tool was unavailable.
> **Workspace:** `~/Projects/rust-daw`
> **Agent and date:** Gitar / 2026-12-18 UTC date not independently confirmed

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Playback command handling | `third_party/vst3-host/src/playback.rs` | Defer only `InputQueueRejected`, tagged with the current plugin generation. Timed-out and crashed commands are dropped and never retried; the generation advances so they cannot replay into a fresh helper. | Implemented; regression coverage present, execution unverified |
| Realtime runner | `third_party/vst3-host/src/realtime.rs` | Defer only `InputQueueRejected`, tagged with the current plugin generation. Timed-out and crashed commands are dropped rather than retried across helper generations. | Implemented; regression coverage present, execution unverified |
| Regression coverage | `third_party/vst3-host/src/playback.rs` | Tests assert that a timed-out NoteOff is dropped while the younger NoteOn drains, and is not replayed after a generation change; zero-allocation/no-log assertions are retained. | Added; not executed |

## 2. Current state and real screenshots

This is non-UI work; no screenshot applies. The tests cover dropping a timed-out NoteOff ahead of a younger NoteOn and preventing replay after a generation change. Execution was unavailable, so there is no behavioral test evidence yet.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Focused crate tests | `mise x rust@stable -- cargo test --manifest-path third_party/vst3-host/Cargo.toml --lib` | Not run: Bash returned `NOT AVAILABLE` before the command could execute. |
| Rust format | `mise x rust@stable -- cargo fmt --manifest-path third_party/vst3-host/Cargo.toml -- --check` | Not run: Bash returned `NOT AVAILABLE` before the command could execute. |
| Diff whitespace | `git diff --check` | Not run: Bash returned `NOT AVAILABLE` before the command could execute. |
| Workspace tests / strict Clippy / release build | Repository gates named in `AGENTS.md` | Not run because shell execution was unavailable. |
| App launch / UI / audio | Not applicable to this source-only change | No UI or audio acceptance was performed. |

## 4. Known issues and limitations

- Rust syntax, formatting, compilation, and test behavior remain unverified.
- Regression tests cover dropped timed-out NoteOff commands and younger-command draining in both handling paths; the tests were not executed. Panic-timeout behavior has no dedicated new regression test.
- The workspace's pre-existing dirty state could not be checked.

## 5. What remains: next priorities

- **P0:** Run the focused `vst3-host` library tests and formatting check; confirm the timeout-drop and generation-isolation assertions, and fix any failures.
- **P1:** Run the repository's required workspace validation gates, including tests, strict Clippy, and release UI build.
- **P1:** Inspect Git status/diff to distinguish inherited changes, then commit only when the intended staged set is safe.

## 6. Git state and deliverables

- Branch and HEAD: Unknown; the `git status --short && git branch --show-current` command could not execute.
- Committed: No. Pushed: No.
- Files changed by this task: `third_party/vst3-host/src/playback.rs`, `third_party/vst3-host/src/realtime.rs`, and this report.
- Pre-existing changed/untracked files: Unknown because Git status was unavailable.
- New artifacts/screenshots: This report only; no screenshots or generated artifacts.
- Secret/privacy checks: No remote publishing or secret-bearing data handling was performed; the full working tree could not be inspected.

## 7. Next-agent handoff

Run the focused crate test and formatting commands, then run the repository validation gates. Confirm that only `InputQueueRejected` commands are deferred in both `AudioSideChannels::apply_control` and `RealtimePluginRunner::process`; timed-out and crashed commands must be dropped and never replayed into a fresh helper generation. Check the tree before staging because inherited changes are unknown. No project-wide milestone or audio/UI status changed; update the verified-state handoff only if subsequent validation changes that status.
