# Rusty Agent Report: 2027-01-01 / Every fast double-click makes its note, and the keys work after a click

> **Status:** Implemented, tested locally and seen in the compiled app. Not reviewed, not pushed, not merged, not installed.
> **Workspace:** `~/checkouts/q07-notes`, branch `claude/q07-fast-notes`, base `024edf1e56f6` (the approved head of B19, in `main` since as `fe48420`)
> **Agent and date:** Claude (omp), writer Q07Writer, 1 January 2027. Board item Q07.

## 1. What I implemented

Paths are relative to `crates/daw-ui/src/`.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| What a double-click is | `studio_clicks.rs` (new) | egui counts clicks for the whole window: the second pair of two quick double-clicks was a third click and made nothing. Rusty now counts two quick clicks on one place of one surface itself, with egui's own limits of 0.3 s and 6 px. It reads every release of the frame, each with its own place. | Working |
| Notes | `studio_piano.rs`, `studio_piano_gestures.rs`, `studio_undo_steps.rs` | Several clicks in one frame all count, also two finished double-clicks. Each note closes an undo step of its own. | Working |
| Chord name | `studio_piano.rs` | In a strip of its own, 20 px high, always there, between the note strip and the ruler. Its legend stands over the keys and the name over the grid. | Working |
| While the program is held up | `studio_repaint.rs`, `studio_clicks.rs` | The time between two clicks stops while a frame that was due is more than 0.1 s late. After a click that a second one can follow, the window draws for 0.3 s, so that it notices. | Working, one rare case left, see 4 |
| Count of the notes | `studio_piano.rs` | Keeps the width of four digits. The hundredth note wrapped the toolbar at some widths and moved the grid. | Working |
| COMMIT GROOVE | `studio_piano.rs` | The GROOVE section goes to the next line as a whole when it does not fit. At the default width the key lay outside the window; only a long chord name used to push it into view. | Working |
| New clip, open channel | `studio_arrange_row.rs`, `studio_arrangement.rs`, `studio_arrange_drag.rs`, `studio_session.rs`, `studio_track_management.rs` | The same count. In the mixer and in Session one click right after another one opened the channel; that is gone. A click on an audio lane seeks also right after a click elsewhere. | Working |
| Keys after a click | `studio_keys.rs` and the places that asked `wants_keyboard_input()` | See below. | Working |
| Imports | `studio_library_dnd.rs` | Drops that one frame delivers together are one step each. So are two library drags when the button is down again in the frame that ends the first. | Working |

Who gets a key while a widget has the keyboard:

| The widget | Keeps | The song gets |
| --- | --- | --- |
| text field, number box | every key | nothing |
| anything, with a menu or a window in front | every key | nothing |
| reached with Tab | Space, Enter, Tab, arrows, Home | letters, Delete, Ctrl shortcuts |
| clicked: library list, grip, volume knob of the step grid | arrows, Home; the library also Enter | everything else |
| clicked: drum pads | their letters and digits | everything else |

Decisions, and why:

- **Space on a clicked library sound** still plays the sound while the song is stopped and the pointer rests on the library. That was built on purpose and its help text says so. With the song playing, or the pointer anywhere else, Space is the transport.
- **After the arrow keys** the library, a grip or a knob counts as used with the keyboard, and keeps Space, Enter and Tab.
- **Two double-clicks in one frame** make two notes, but only one clip. Marked as a shortcut in the code.
- **The pencil** was left out, as the brief says. Resize, snapping and pitch zoom were not touched.
- **Ctrl+Z and the undo steps** after a click came with X2 and B19. They are proven here, not changed.
- **Three places still ask `wants_keyboard_input()`:** Escape for a preview, where egui has already taken the keyboard away, and two that decide whether a marker may take the keyboard.
- **One existing test was changed:** `studio_arrange_drag_tests.rs` filled and checked a field that no longer exists. Nothing else in it changed.

## 2. Current state and screenshots

From the release build of `89a46db`, which looks the same as the final one, on a private X server and sound server with a throwaway home.

![1540 px, without and with a named chord](fast-notes/chord-strip-1540.webp)

![1300 px, without and with a named chord](fast-notes/chord-strip-1300.webp)

![100 notes, made while the song played](fast-notes/hundred-while-playing.webp)

Rubric for a dense editor (rows 4, 5 and 7 do not apply): colour 2, live readout 2, one-frame response 2, navigation 2, no fuzz 2, palette 2, type and copy 1, performance 1, delight 0. 14 of 18, which is below the 83% for new screens: the strip keeps the capitals of the toolbar around it, its paint time was not measured, and there is no joke. No zero on rows 1 to 3.

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| Tests before each change | `logs/red-1.log` to `red-8.log` | Failed as intended: 5 for fast entry, 2 for the grid, 3 for clip and channel, 6 for the keys, 1 for COMMIT GROOVE, 2 for the imports, 3 for a program that is held up. Three guards passed before and after: one note for 2 to 7 quick clicks, a text field, a number box. |
| Every gate on the final head | format, layout, licences, scripts, workspace Clippy, `rt_no_alloc`, the whole test run | In `gates-final/` and in the handoff `Q07.md`, because this file is part of that head |
| App, notes | 100 double-clicks in random order, counted in the saved song, at 0.20, 0.31 and 0.65 s from one to the next, with the playhead off a chord, on a named chord, and while the song plays, at 1540 and 1300 px | On the build of `89a46db` 20 of 21 batches have 100 of 100 at the right places, the grid never moved, and 100 Ctrl+Z take away 100 notes. In three batches at 1540 px the song was saved and counted after every single Ctrl+Z, in the others at 50, 99 and 100. **One batch had 99:** 0.31 s, 1300 px, playing. The computer was busy and the program stood still between two clicks; the rule for that was added afterwards. The batches were not all repeated with it, the handoff says which were. |
| App, program held up | The program stopped for 0.5 to 1.2 s around and between the clicks, at rest and while playing | Before the rule 106 of 160 (`logs/held-before.log`). On the final source, build of `b755622`, 159 of 160 (`logs/held-after-1.log`), one of 30 lost in the hold-up of 1.2 s while playing. |
| App, clip and channel (build of `f32d6f3`) | a double-click 0.1 s and 0.3 s after a click on a header, the ruler, a library sound, a lane, a tab, a clip | 40 of 40 clips, one Ctrl+Z each; 60 of 60 channels |
| App, keys (build of `89a46db`) | after a click on a library sound and on a drum pad: Space twice, M, L, Delete, Ctrl+Z; on the sound also Ctrl+D and Tab. The saved song was compared | 9 of 9 |
| App, imports (build of `89a46db`) | three library drags, 1.5 s, 0.2 s and nothing between them | 3 clips each time, and Ctrl+Z takes one at a time |
| Listening, sound card, Johnny's desktop | | Not tested |

Logs are in `~/.local/state/rusty-launch-run/q07-20270101/`. The scripts are in `rig/`: `fast.py`, `desk.py`.

## 4. Known issues and limitations

- **Known and rare, a lost note:** 29 of 30 in one hold-up of 1.2 s while the song played. By the code of egui, a button that is down for more than 0.8 s is no click, and a hold-up that begins while the button is down looks like that. [Inference] Not repaired: it would change what a long press means everywhere.
- **Known and rare, an undo count that differed:** in two batches of the hold-up runs the saved file did not match after as many Ctrl+Z as notes. In the second one the picture shows the song back at its start, and the status line still speaks of a save that lacks the newest changes, so the script read the file too early. The first, with an earlier build, left no picture, and its cause is not proven (`logs/held-after.log`, `logs/held-after-2.log`).
- Two slow clicks on one place while the program stands still count as a double-click, because nobody knows when they were made.
- A second click later than 0.3 s makes no note, as before.
- egui gives a click that is pressed and released in one frame to what lies under the newest place of the pointer. When the mouse is already on another widget by then, the click goes there. Only for frames slower than the click itself; not seen in the app.
- At 1540 px the GROOVE line costs the grid one line of the toolbar.
- At 1300 px the LENGTH box is cut off by a few pixels at the right edge, as before.
- After Tab has switched the view, egui gives the keyboard to the first widget, so a second Tab walks on instead of switching back. As before.
- A file drop that lands while a fader is held shares the step of the fader, as before.

## 5. What remains

Johnny's look: double-click a melody into the piano roll as fast as he can, and count it.

## 6. Git state and deliverables

- Branch `claude/q07-fast-notes`. Commits: `ce63f0f` notes, `5c0ad9e` chord strip, `f32d6f3` clip and channel, `2be056c` COMMIT GROOVE, `c102a54` keys, `2f36166` imports, `d1aebe1` and `89a46db` small ones, `a6f907e` and `b755622` the held up program, then this report. The exact head and tree are in the handoff.
- Committed: yes. Pushed: no.
- No new dependency, no change to the project file, no new field in `Studio`, no raised limit.
- The pictures show only a test song and contain no private details.

## 7. Next-agent handoff

Read `~/Desktop/Rusty-Launch-Reset/run/handoffs/Q07.md`. A new widget that takes the keyboard when it is clicked calls `focus_by_click`, never `request_focus`; a new shortcut asks `keys_taken`. A new double-click asks `double_clicked` from `studio_clicks.rs`, never the one of egui. About thirty knobs and faders still use egui's for their reset; they were not part of this item. To undo this work, revert the commits; none changes saved data.
