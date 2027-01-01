# Rusty Agent Report: 2027-01-01 / Every fast double-click makes its note

> **Status:** Implemented, tested locally and seen in the compiled app. Review 1 by Q07Review asked for changes on `46fb719`. Review 2 approved `cc7af02`. After it only words changed, in this report, the CHANGELOG and one comment. Not merged, not installed.
>
> **Split:** the coordinator took the keys after a click and the imports out of this branch. They are kept on `claude/q07-keys-imports` and go on as B28.
> **Workspace:** `~/checkouts/q07-notes`, branch `claude/q07-fast-notes`, started from `024edf1e56f6` (B19), `main` `993ed1fe6c5b` merged
> **Agent and date:** Claude (omp), writer Q07Writer, 1 January 2027. Board item Q07.

## 1. What I implemented

Paths are relative to `crates/daw-ui/src/`.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| What a double-click is | `studio_clicks.rs` (new) | egui counts clicks for the whole window: the second pair of two quick double-clicks was a third click and made nothing. Rusty now counts two quick clicks on one place of one surface itself, with egui's own limits of 0.3 s and 6 px. It reads every release of the frame, each with its own place. | Working |
| Notes | `studio_piano.rs`, `studio_piano_gestures.rs`, `studio_undo_steps.rs` | Several clicks in one frame all count, also two finished double-clicks. Each note closes an undo step of its own. | Working |
| Chord name | `studio_piano.rs` | At the right end of the strip with the selected note, always at the same place. A name that does not fit ends with "…" and stands whole in its help. It never reaches the timing text. | Working |
| While the program is held up | `studio_repaint.rs`, `studio_clicks.rs` | The time between two clicks does not count while a frame that was due is more than 0.1 s late. Clicks that can have been made more than 0.6 s apart stay single, and the first one acts after that time at the latest. One hole is left, see 4. | Working |
| Count of the notes | `studio_piano.rs` | Keeps the width of four digits. The hundredth note wrapped the toolbar at some widths and moved the grid. | Working |
| COMMIT GROOVE | `studio_piano.rs` | The GROOVE section goes to the next line as a whole when it does not fit. At the default width the key lay outside the window; only a long chord name used to push it into view. | Working |
| New clip, open channel | `studio_arrange_row.rs`, `studio_arrangement.rs`, `studio_arrange_drag.rs`, `studio_session.rs`, `studio_track_management.rs` | The same count. In the mixer and in Session one click right after another one opened the channel; that is gone. A click on an audio lane seeks also right after a click elsewhere. | Working |

Decisions, and why:

- **Two double-clicks in one frame** make two notes, but only one clip. Marked as a shortcut in the code.
- **A hold-up that cannot be told from slow clicks** counts as slow clicks: a missed note is better than one he did not ask for.
- **The empty band** under the toolbar is the strip of the selected note. It keeps its height, so that selecting a note does not move the grid.
- **The pencil** was left out, as the brief says. Resize, snapping and pitch zoom were not touched.
- **One existing test was changed:** `studio_arrange_drag_tests.rs` filled and checked a field that no longer exists. Nothing else in it changed.

## 2. Current state and screenshots

From the release build of `23f3599`, on a private X server and sound server with a throwaway home.

![1540 px: nothing selected, and a note selected on a named chord](fast-notes/chord-1540.webp)

![980 x 640, the size the window opens with, editor pulled up: nothing selected, and a note selected on a named chord](fast-notes/chord-980.webp)

Rubric for a dense editor (rows 4, 5 and 7 do not apply): colour 2, live readout 2, one-frame response 2, navigation 2, no fuzz 2, palette 2, type and copy 1, performance 1, delight 0. 14 of 18, below the 83% for new screens: the name keeps the capitals of the toolbar around it, its paint time was not measured, and there is no joke. No zero on rows 1 to 3.

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| Tests before each change | `logs/red-1.log` to `red-9.log` | Failed as intended: fast entry, the grid, clip and channel, COMMIT GROOVE, a program that is held up, and the limit for slow clicks. One guard passed before and after: one note for 2 to 7 quick clicks. |
| Every gate on the final head | format, layout, licences, scripts, workspace Clippy, `rt_no_alloc`, the whole test run | In `gates-final-2/` and in the handoff `Q07.md`, because this file is part of that head |
| App, notes, final build, quiet computer | 100 double-clicks in random order, playhead on a named chord | Runs beside the hosted checks. The numbers, each with its load, follow in the pull request and the handoff. |
| App, notes, final build, busy computer (load 13 to 28) | the same, 0.31, 0.65 and 0.20 s apart, on a named chord | 1540 px: 100, 100, 100. 1300 px with busy loops of another test beside it: **80, 93, 100**. 1540 px while playing: 100, 100, **87**. The 80 and the 87 had frames of 331 and 381 ms (median), the 93 single ones up to 409 ms. |
| App, notes, final build, by the reviewer (load 10 to 25) | the same, 1300 px | 300 of 300 |
| App, notes, build of `89a46db` | the same off a chord, on a named chord and while the song plays, counted in the saved song | 20 of 21 batches have 100 of 100 at the right places, the grid never moved, and 100 Ctrl+Z take away 100 notes. One batch had 99: the computer was busy and the program stood still between two clicks. The rule for that came afterwards. |
| App, program held up | The program stopped for 0.5 to 1.2 s around and between the clicks | 159 of 160 twice, on build `b755622`, before the hard limit. Not repeated with it: hold-ups longer than about 0.5 s now cost the note on purpose. |
| App, clip and channel (build of `b755622`) | a double-click 0.1 s and 0.3 s after a click on a header, the ruler, a library sound, a lane, a tab, a clip | 40 of 40 clips, one Ctrl+Z each; 60 of 60 channels |
| Listening, sound card, Johnny's desktop | | Not tested |

Logs are in `~/.local/state/rusty-launch-run/q07-20270101/`. The scripts are in `rig/`: `fast.py`, `desk.py`.

## 4. Known issues and limitations

- **A very busy computer costs notes.** When Rusty draws only two or three times a second, or stands still for more than about half a second between the two clicks, nobody can tell them from two slow ones, and no note is made. That is the price of the limit.
- The test script read the song file too early under load, three times after Ctrl+Z and once after a batch. In the last case the picture shows the right song and the status line "one more save follows with your newest changes". That very likely explains the others. An aimed check, one note and one Ctrl+Z, was right 30 of 30 times (`logs/undone.log`).
- **One hole in the limit, found in review 2.** When the program stands still while the song and the mouse are at rest, two clicks 1.0 to 1.5 s apart on one place can still make a clip, and by the code a note, or open a channel. At rest no frame is due, so the hold-up looks like rest. One Ctrl+Z repairs it.
- A second click later than 0.3 s makes no note, as before.
- egui gives a click that is pressed and released in one frame to what lies under the newest place of the pointer. When the mouse is already on another widget by then, the click goes there. Only for frames slower than the click itself; not seen in the app.
- At 980 x 640, with the editor pulled up, two rows of notes are in view and the drawing area of the velocity lane lies below the window. The GROOVE line costs 36 px of that. The low height belongs to B09.
- At 1300 px the LENGTH box is cut off by a few pixels at the right edge, as before.

## 5. What remains

Johnny's look: double-click a melody into the piano roll as fast as he can, and count it.

## 6. Git state and deliverables

- Branch `claude/q07-fast-notes`. The commits `c102a54` (keys) and `2f36166` (imports) are reverted in it. Review 2 approved `cc7af022eead`, tree `61d75b906250`. The head with these last words is in the handoff.
- Committed: yes. Pushed: no.
- No new dependency, no change to the project file, no new field in `Studio`, no raised limit.
- The pictures show only a test song and contain no private details.

## 7. Next-agent handoff

Read `~/Desktop/Rusty-Launch-Reset/run/handoffs/Q07.md`. A new double-click asks `double_clicked` from `studio_clicks.rs`, never the one of egui. About thirty knobs and faders still use egui's for their reset; they were not part of this item. To undo this work, revert the commits; none changes saved data.
