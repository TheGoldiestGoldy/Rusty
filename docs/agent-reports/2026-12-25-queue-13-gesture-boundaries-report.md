# Rusty Agent Report: 2026-12-25 / Queue 13 gesture boundaries

> **Status:** Broader History candidate implemented; scoped tests passed; exact-commit independent review, current-main reconciliation and hosted checks pending.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/q13-step-history`, base `45e96cdaf734e535eaa258e447d81f2b0f0d37bd`.
> **Agent and date:** Codex, 25 December 2026.

## 1. What I implemented

- Finish conflicting piano move, resize and velocity previews before STEP input, and keep note edits and associated clip-length changes in their own history boundaries. Unrelated pending edits stay pending.
- Refuse STEP changes to the clip currently receiving a MIDI overdub, with a message, without stopping the take. Other clips and non-overdub takes are not blocked.
- Capture before and after states for note and structural operations, including arrangement and Session creation. Reject an unsafe STEP transition with a message instead of projecting an unknown predecessor.
- Keep pending note history within its approximate memory budget, with the existing single-oversized-entry exception.
- Add focused regression cases for pending same-clip changes, multi-clip previews, no-ops, clip creation and duration, selection, undo/redo, capacity and arrangement/session overdub targets.

## 2. Current state and real screenshots

The compiled development app opened a disposable copy of the legacy drum fixture in a private Xvfb session. STEP was visible in `/tmp/rusty-q13-ui.rieEwA/steps-clean.png`. Physical gestures, playback and listening were not verified. The command-driven double-click/undo screenshots did not establish the expected state transitions and are not claimed as a pass.

## 3. Verification

| Check | Result |
| --- | --- |
| Xvfb/bubblewrap `rusty-cargo +1.97.0 test -p daw-ui --locked` (whole UI crate, after the release-path and hosted-failure repairs) | 1,855 passed, 0 failed, 38 ignored |
| `rusty-cargo +1.97.0 test -p daw-core --locked`; workspace strict Clippy; `fmt --all -- --check`; layout and license checks | Passed |
| Xvfb/bubblewrap `rusty-cargo +1.97.0 test -p daw-ui --locked step_sequencer_tests:: -- --test-threads=1` | 40 passed, 0 failed |
| Same command, `piano_tool_tests::` | 78 passed, 0 failed |
| Same command, `history_tests::` | 13 passed, 0 failed |
| Same command, `midi_lane_tests::` | 14 passed, 0 failed |
| Same command, `session_recording_tests::`, `midi_lane_clip_tests::`, `clip_edit_tests::` | 20, 16 and 28 passed respectively |
| `rusty-cargo +1.97.0 test -p daw-core --locked snapshot::tests:: -- --test-threads=1` | 10 passed |
| `rusty-cargo +1.97.0 fmt --all`; scoped strict daw-ui Clippy; source layout and license checks | Passed on the repaired candidate |
| Native build | Passed before the final preview-state relocation; not repeated after it |
| Native audio, hardware and listening | Not tested |

The hosted run on `3e415303` failed two library pad-load tests: a track added with no other gesture pending left history open, which deferred the load. A structural boundary now applies only when another gesture is already pending. Normal piano release also keeps a preview the history budget refuses, with retry and cancel. Earlier scoped runs exposed fixture and source-layout failures; they were repaired before the passing runs. ALSA emitted missing-device diagnostics inside the isolated environment.

Two independent reviews of `edf879ade0c02c760d4ee5adac3695a60259bf04` requested changes: a release on a second open clip dropped its drag, any rejected drop stayed waiting, and STEP repeat or performance edits could shift the notes a waiting preview named. The repairs and their tests were written after local usage passed the 70 GB build limit, so they were **not built or run locally**; hosted CI is their only execution. The counts above predate them.

## 4. Known issues and limitations
- A structural edit that cannot be separated from a pending gesture (for example, splitting two clips on one track during a tap-tempo burst) still joins that gesture's undo step, without a message.


Independent review of `3300e8711a05032ee290033a4fc7542973324c3e` requested changes for multi-clip atomicity and stale drag previews. A recheck of `5b825e3f855084f26bb6e390462d408f71fa0f46` found unrelated pending piano edits grouped together. Review of `1ca8ab296984b17fee2c650502f4bf3134c361fc` found no-op ownership, missing creation baselines and same-field duration risks. Johnny authorized the broader History design. Independent review of `4ea967a8d8f68645bbb4d23eb709a6c4c1ade350` then found that capacity refusal could discard a preview and that a later unrelated edit could be pulled into a prerequisite closure. Repairs require a fresh exact-commit review and hosted CI. Unsupported or conflicting predecessor states are retained and STEP is refused until the pending edit finishes. The earlier native screenshot predates these changes; the latest native attempt reached a recovery dialog instead of verifying gestures. Physical acceptance and installation remain unverified.

## 5. What remains: next priorities

- Obtain independent review of the exact candidate, including note ownership, multi-clip atomicity, recording target identity and cancellation.
- Recheck any repair, hosted CI and current main before any authorized merge. Obtain physical/listening acceptance separately.

## 6. Git state and deliverables

- Branch `codex/q13-step-history`; base listed above. PR #362 is open; exact-commit independent review remains required.
- Screenshots are private disposable evidence under `/tmp/rusty-q13-ui.rieEwA/`; no user project was edited.

## 7. Next-agent handoff

Read the Queue 13 and 350 handoff. Preserve the previously merged #281 and #297, Queue 06 work, unrelated pending history and active recording. The owner approved finishing the first conflicting note gesture, rejecting STEP edits on a clip during its overdub, and the broader History design. Do not merge before exact-head independent approval, green hosted checks and current-main reconciliation.
