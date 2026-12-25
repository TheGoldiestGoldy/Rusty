# Rustie Agent Report: 2026-12-25 / undo and a late plug-in value

> **Status:** Implemented and tested with the test plug-in. Not tried in the running app.
> **Workspace:** the `knob-flake` worktree of this repository, branch `claude/flaky-knob-undo`
> **Agent and date:** Claude writer, 25 December 2026

## 1. What I implemented

`an_unrelated_undo_keeps_a_turned_knob` failed now and then on a busy computer. It was a real bug, not only a test assumption.

- Turning a knob on a plug-in's card captured the plug-in's state even with playback stopped. A stopped stream cannot give the worker the new value, so that capture could only store what the worker had taken after its previous capture.
- When the computer was busy, an earlier knob value reached the worker after its capture. The later capture then became the newest undo step. Undo took that back instead of the user's last edit, and dropped the knob value just set.
- A value that the worker takes after its last capture for any other reason, for example from the plug-in's own window, has the same effect without load.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Knob on the card | `crates/daw-ui/src/studio_plugin_params.rs` | While the stream is parked, no capture, unless the plug-in announced a changed state that nothing else holds (a preset loaded in its window) | Working in tests |
| Announced state | `studio_plugin_hand_set.rs`, `studio_plugin_start.rs` | Each worker remembers an announcement until a capture stores it, or undo or a preset replaces it | Working in tests |
| Tests | `studio_plugin_start_tests.rs` | Two new tests; the flaky test is unchanged | Passed |

The knob value itself stays unsaved until playback runs, as before, and the project says so.

## 2. Current state and real screenshots

No visual change.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Reproduction | new test `an_unrelated_undo_ignores_a_value_the_plugin_took_late` before the fix | Failed every time it was run, with the reported message ("Renamed", expected "Audio") |
| Announced state | new test `a_knob_turned_while_stopped_stores_an_announced_state` | Passed before and after the fix; it guards the exception |
| Rust tests | `python3 scripts/test-local.py -p daw-ui -- plugin history`, with `main` merged | 170 passed, 0 failed |
| Under load, rule switched off | the flaky test, 32 busy loops on the same two processors, 20 runs | 5 failed: 4 with the reported message, 1 with "the value never reached the project" |
| Under load, with the fix | the flaky test and the new one, same load | 12 of 12 runs passed. A second run passed at least its first 20; a restart of the computer ended it and removed its logs |
| Format, source layout | `cargo fmt --all -- --check`, `scripts/check-source-layout.py` | Passed |
| Clippy | see section 4 | Not run here |
| Full suite, release, app, sound | none | Not tested |

One further load run of 60 is left out: another worktree had replaced the test program in the shared build folder while it ran. The load runs were made before `main` was merged.

## 4. Known issues and limitations

- **Clippy was not run.** The shared build lock was held by another worktree's test run that had stopped making progress in `finalizer_spawn_failure_retires_delayed_backend_callback_off_ui` (all its threads asleep). That hang is on record in the plug-in start report.
- The other failure, "the value never reached the project", was seen once, without the fix. It was not seen in the runs with the fix, but there are too few to rule it out. Possible cause, read in the code and not proven: `has_taken_values` waits a fixed time after the audio thread takes a value, not until the worker has it. On a busy computer the state can then be older than the value, and the value is still marked as saved. That would lose a knob turn.
- While playback runs, a late value can still become its own undo step at the next capture, for example on Save.
- A plug-in that announces a changed state for ordinary parameter moves is still captured while stopped, so it can still show the old behaviour.

## 5. What remains: next priorities

- P1: let the bridge say when the worker has taken a value, and mark it as saved only then. Acceptance: a test that holds the bridge back and finds the value still unsaved.
- P1: the hang in `finalizer_spawn_failure_retires_delayed_backend_callback_off_ui`.

## 6. Git state and deliverables

- Branch `claude/flaky-knob-undo`; see the pull request for the head. Committed and pushed: Yes.
- Secret/privacy checks: diff read; no personal data or secrets.

## 7. Next-agent handoff

For load runs, copy the test program, `daw-plugin-host` and `librusty_test_clap.so` into one private folder first. The shared build folder can change under a running test.
