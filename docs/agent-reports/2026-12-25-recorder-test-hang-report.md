# Rustie Agent Report: 2026-12-25 / recorder test hang

> **Status:** Implemented.
> **Workspace:** `Rusty-wt/test-hang`, branch `claude/recorder-test-hang`
> **Agent and date:** Claude, 25 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Tests only | `crates/daw-ui/src/studio_recorder_tests.rs` | `ReleaseGateOnDrop`, declared after `studio` in the 13 tests that hold a writer or callback on a gate they release by hand | Working |
| Tests only | same | `retained_work` copies the finalizer state out, so no assertion runs under the recovery locks (four tests) | Working |

A failed assertion inside those locks poisoned them. Dropping the studio then panicked inside a destructor, and dropping the rest of the recording joined a writer that only later test code would release. The test held `NEW_RECORDING_TEST_SERIAL`, so the other recorder tests waited for ever. With the gate released but the locks still poisoned, the test program aborted instead, so both changes are needed.

## 2. Current state and real screenshots

No interface change.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Reproduction | old tests, forced panic under the locks, `timeout 45` | Hung (exit 124) |
| Gate guard alone | same, with the guard | Test program aborted on the poisoned lock (exit 134) |
| Fixed tests | forced panic in each of the 13 tests, one at a time | All 13 failed normally (exit 101) |
| Recorder tests | `python3 scripts/test-local.py -p daw-ui -- recorder_tests` | 181 passed, 0 failed |
| Clippy | `cargo clippy -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Format and layout | `cargo fmt --all -- --check`, `check-source-layout.py` | Passed |
| Full workspace, app launch, audio | | Not run |

The forced panics were temporary and are not committed.

## 4. Known issues and limitations

The assertion that most likely failed under load is not one of the 150 ms limits. It is "writers were not stopped after callback retirement" in `finalizer_spawn_failure_retires_delayed_backend_callback_off_ui`. The test waits for the stream's `dropped` flag, then polls three times, 2 ms apart. The teardown thread sets that flag before it sends its completion, so a delayed thread can leave the writers not yet stopped. This is read from the code and the earlier debugger dump; the original panic message was not seen. A plain failure of a 150 ms limit outside the locks does not hang this test. The assertion is unchanged.

## 5. What remains: next priorities

P2: in that test, wait with a deadline for the writers to be stopped before asserting it.

## 6. Git state and deliverables

- Branch `claude/recorder-test-hang`, based on main at `6f1374f`; the pull request shows the head.
- Committed and pushed: yes.
- Changed files: the test file and this report.
- No changelog line: nothing a user sees changed. No private data in the diff.

## 7. Next-agent handoff

In a test that holds a worker on a gate, declare `ReleaseGateOnDrop` after `studio`, and read locked state into values before asserting.
