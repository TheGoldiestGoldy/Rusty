# Rustie Agent Report: 2026-12-18 / VST3 MIDI timeout retry

> **Status:** Partial — implementation and regression tests were added; execution and commit were blocked because the shell tool was unavailable.
> **Workspace:** `~/Projects/rust-daw`
> **Agent and date:** Gitar / 2026-12-18 UTC date not independently confirmed

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Playback command handling | `third_party/vst3-host/src/playback.rs` | Keep a timed-out command in the existing single deferred slot, stop draining younger commands, and retry it first on later blocks. A repeated timeout retains the slot. Confirmed crashes remain dropped. | Implemented; not compiled or tested |
| Realtime runner | `third_party/vst3-host/src/realtime.rs` | Apply the same bounded timeout retry policy to deferred commands and newly drained ring commands; keep crash dropping behavior. | Implemented; not compiled or tested |
| Regression coverage | `third_party/vst3-host/src/playback.rs` | Replaced the timeout-drop assertion with retry/order assertions and added realtime-runner coverage. Both exercise a timed-out NoteOff ahead of a younger NoteOn, including a repeated timeout, and retain zero-allocation/no-log assertions. | Added; not executed |

## 2. Current state and real screenshots

This is non-UI work; no screenshot applies. The new tests are intended to verify that the NoteOff is retried before its younger command, but execution was unavailable, so there is no behavioral test evidence yet.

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
- The added regression tests check NoteOff retry and ordering in both handling paths. Panic-timeout behavior is covered by the common deferred-command branches in code but has no dedicated new regression test.
- The workspace's pre-existing dirty state could not be checked.

## 5. What remains: next priorities

- **P0:** Run the focused `vst3-host` library tests and formatting check; fix any failures.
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

Retry the focused crate test and formatting commands, then run the repository validation gates. Confirm that a timed-out NoteOff is retried before younger MIDI commands in both `AudioSideChannels::apply_control` and `RealtimePluginRunner::process`. Check the tree before staging because inherited changes are unknown. No project-wide milestone or audio/UI status changed; update the verified-state handoff only if subsequent validation changes that status.


---

## Later tested supersession · 2026-12-20 (Lisbon, 420 review repair)

> **Provenance and scope:** Sections 1–7 above are the original Gitar 2026-12-18 report and verification history, restored verbatim from commit `4eaa067`, which preserved the external `b4ae34d` report untouched (external commit `d550e34` had rewritten that history). The original author did not run verification; the unexecuted "retry timed-out command" design described above was later deliberately superseded. This appended section records later writer verification and corrects the deferred-command exception; it does not claim the original author verified anything.

- **Behavior superseded by the tested parent:** The tested source `4eaa067` (unchanged by external report-only `d550e34`) already replaced the retry design above. The real `PluginHostProcess` timeout sets `dead = true`, kills the child, and latches the helper, so a timed-out command cannot be retried successfully within the same helper generation. The 420 repair uses an explicit plugin `generation()` epoch that invalidates deferred controls across helper death/recovery. Only non-panic `InputQueueRejected` commands occupy the playback/realtime deferred slot for the current generation. `PluginCrashed` and `PluginTimeout` are fatal: they are dropped, never deferred or replayed, while the bounded one-ring-per-block drain continues.
- **Panic `InputQueueRejected` exception:** a `HybridCommand::Panic` or `RtCommand::Panic` returning `InputQueueRejected` is not stored in the deferred command slot. The callback stops draining so the processor's pending panic snapshot/mapped-controller obligation is retried ahead of younger controls. In-process pending note releases and mapped panic controllers retry at block start/callback gate; isolated helpers report authoritative pending state on Process/ProcessBuses responses and live preflight errors, while unknown-status errors preserve the existing latch.
- **Later verification (writer-run, not Gitar):** exact tested candidates `4eaa067` and its 420 review-repair descendants ran offline vendored debug/release unit suites, strict Clippy and process-isolation checks, workspace tests/release RT/Clippy/fmt/license/notices/diff/debug build, real VST3 pipe/SHM fixtures, actual built JSON helper matched/mixed-version tests, and scripted subprocess helper fault/recovery tests. Exact logs, hashes and remaining external gates are recorded in `420-worker/HANDOFF.md` and the numbered 420 brief. Tests cover dropping timed-out commands with younger-command drain, zero allocation/free/log assertions, stale controls not replaying after generation change/recovery, real helper process death/timeout, and both Process forms. No physical audio/listening or installation acceptance is claimed. Healthy and first-fault isolated JSON IPC still allocates serde/command/response buffers; the latched-dead callback drain and in-process callback paths are allocation/log-free.
