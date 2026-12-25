# Rusty Agent Report: 2026-12-25 / Queue 03 buffer rollback

> **Status:** Implemented for review. Tested with a fake rejection only; no physical device.
> **Workspace:** `~/Projects/Rusty-wt/q03-buffer-rollback`, from `origin/main` `081a7cf`
> **Agent and date:** Claude Code, 25 December 2026

## 1. What I implemented

Queue 03 (Explain real latency and apply buffers safely): a buffer change that fails now restores the previous working setting and stream.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Buffer trial | `crates/daw-ui/src/studio_buffer_change.rs` | A change is a trial until a stream opens with it. An open that fails, falls back to another driver or does not offer the size restores the buffer, the saved preference, the stream and playback, and reports why. | Working in tests |
| Hooks | `studio_audio_health.rs`, `studio_output.rs`, `studio.rs` | Start the trial, judge every playback open, settle delayed failures each frame. Stop and Pause keep a restore stopped. | Working in tests |
| Docs | `CHANGELOG.md`, `docs/AUDIO_ENGINE.md` | Describe the behaviour. | Done |

A newer change replaces the trial and keeps the last size that opened. A later output, driver or preferred-rate choice, or a lost output, ends it. With no working stream before the change, the new size is kept. A rounded period is not a failure.

## 2. Current state and real screenshots

The message uses the existing error line. No layout changed. The app was not launched and there are no screenshots.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Test first | `test-local.py -p daw-ui -- buffer_change_tests` before the fix | 4 failed, 3 passed (the 3 guard behaviour that must not change) |
| Rust format | `cargo fmt --all` | Applied before the test runs |
| Focused tests | `test-local.py -p daw-ui -- <filter>` | buffer 22, audio_health 27, calibration 11, settings 37 passed, 0 failed (filters overlap) |
| Clippy | `rusty-cargo clippy -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Native PipeWire | `rusty-cargo check -p daw-ui --features native-pipewire --all-targets --locked` | Compiles; its tests were not run |
| Layout and licences | `check-source-layout.py`, `check-license-compliance.py` | Passed |
| Release build | | Not run |
| App launch/UI | | Not tested |
| Audio output | | Not tested |

## 4. Known issues and limitations

- The rejection is injected where the playback stream opens. No real backend refused a size.
- A stream that opens and later stalls is handled by the existing stall path, not rolled back.
- A stopped change is confirmed by the silent warm-up stream. A later graph that is too heavy for that buffer (spatial workload) is reported as before, not rolled back.
- Calibration and recording input streams are not part of the trial.
- Storage was 67.5 GB of 70 GB after the last build. Cleanup review is due.
- A Play that was still waiting for plug-ins when the buffer changed is not resumed by a restore.

## 5. What remains: next priorities

- P1: change the buffer on the owner's interface, including a size it refuses.
- P1: native PipeWire quantum change and physical round-trip measurement, still open for Queue 03.

## 6. Git state and deliverables

- Branch: `claude/q03-buffer-rollback`. HEAD: the draft pull request head.
- Committed and pushed for the draft pull request. Not merged or installed.
- Secret/privacy checks: the diff holds no project files, audio or personal paths.

## 7. Next-agent handoff

Read `studio_buffer_change.rs` and its tests. Keep the rule that a size which never opened is never restored to. Full gates and independent review are still needed.
