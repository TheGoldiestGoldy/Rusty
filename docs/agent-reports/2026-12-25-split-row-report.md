# Rustie Agent Report: 2026-12-25 / Studio split, step B3 (one row)

> **Status:** Implemented. Looked at briefly in the running app, without sound hardware.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/split-row`
> **Agent and date:** Claude writer, 25 December 2026

## 1. What I implemented

A code move with no intended change in behaviour, drawing order or widget ids.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Row | `crates/daw-ui/src/studio_arrange_row.rs`, `studio_views.rs` | Header, lane, clips, crossfades, automation and take lanes, and the lane gestures left over from step B2 moved out of `studio_views.rs` | Working |
| Actions | `crates/daw-ui/src/studio_arrangement.rs` | Mute, volume, pan and crossfade length are reported in `ArrangementActions`. `store_row_edits` stores them first, before any other action. The row draws the new value from the control's response, so it does not lag a frame | Working |
| Tests | `crates/daw-ui/src/studio_arrange_row_tests.rs` | Five tests of same-frame values, mute, refused mute and crossfade drags | Passed |
| Limit | `scripts/check-source-layout.py` | `studio_views.rs` 3850 to 2950 (now 2935 lines) | Passed |

The rows no longer write to the project while drawing. `rustfmt` can now format the rest of `studio_arrangement`, so part of the `studio_views.rs` diff is formatting only.

## 2. Current state and real screenshots

The debug build ran on a private X display with software drawing, an empty home folder and no sound devices. Seen in captures: adding a MIDI track, a double-click making a clip, a volume drag to 69% and a pan drag to R27 shown while the button was held, mute greying the clip, unmute, and a double-click returning volume to 100%. The captures are not in the repository.

Not looked at in the app: audio tracks, crossfades, automation and take lanes, trims, and recording.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Tests on the old code | The five new tests before the move | 5 passed |
| Tests can fail | Volume, pan and clip colour deliberately drawn from the old value | 3 of 5 failed, as intended |
| Old and new frame by frame | Temporary test, not committed: scripted hovers, clicks, double-clicks, drags, wheel, ctrl-clicks and context menus over the whole surface of a song with group, MIDI, audio and return tracks | All 57,476 frames identical: shapes, widget ids and rectangles, project, selection, status, errors, playhead, cursor and repaint delay |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `rusty-cargo clippy -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Regression | `test-local.py -p daw-ui --` with 13 filters around the Arrangement | 504 passed, 0 failed |
| Layout | `python3 scripts/check-source-layout.py` | Passed |
| Script tests | `python3 -m unittest discover -s scripts/tests` | 65 passed |
| Full workspace suite, `rt_no_alloc`, release build | | Not run |
| Audio output, hardware | | Not tested |

## 4. Known issues and limitations

The frame comparison did not cover recording, playback, plug-in inserts, library drops, or Escape during a drag. The crossfade handle is still drawn one frame behind the pointer, as before this change. Rusty's storage was at 65.7 of 70 GB during this work.

## 5. What remains: next priorities

P1: independent review and the full gates. P2: the owner tries trims, crossfades and take lanes. P3: part 13 of the plan (one path for project edits), which this unblocks.

## 6. Git state and deliverables

- Branch: `claude/split-row`, from `main` at 13262b5.
- Committed and pushed; see the pull request for the head.
- Secret/privacy checks: the diff is moved source, tests and this report.

## 7. Next-agent handoff

Row drawing is in `studio_arrange_row.rs`. New header controls report an action, draw the new value themselves, and are stored in `store_row_edits`.
