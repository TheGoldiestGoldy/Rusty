# Rusty Agent Report: 2027-01-01 / One Ctrl+Z takes back one step, and a copied channel always pastes

> **Status:** Implemented, tested locally and seen in the compiled app. Review 1 by B19Review asked for changes on `7fdffbb`; they are in this head, which waits for the recheck. Not pushed, not merged, not installed.
> **Workspace:** `~/checkouts/b19-undo`, branch `claude/b19-one-undo-step`, base `main` `782ee54a52e2`
> **Agent and date:** Claude (omp), writer B19Writer, 1 January 2027. Board item B19.

## 1. What I implemented

Paths are relative to `crates/daw-ui/src/`.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| When an undo step stays open | `studio_undo_steps.rs` (new), `studio.rs`, `studio_history.rs` | Before, a step stayed open while any widget had the keyboard (`ctx.wants_keyboard_input()`), so after a click on a drum pad every later edit joined one step. Now it stays open only for what is held: the mouse button, a TAP burst, a LATCH write, a text field or number box while it is typed in, and a turn with the arrow keys. | Working |
| Arrow keys on a focused knob | `studio_undo_steps.rs` | A held key, or presses less than half a second apart, are one step. A longer pause, another key, the wheel or a press of the mouse ends it, before the next edit is made. | Working |
| Leaving a text field | `studio_undo_steps.rs` | A press of the mouse outside the field takes the keyboard from it. egui does that only for a click, not for a drag. After typing a number and turning two knobs, both turns joined one step and Ctrl+Z went to the field. Whether a press is inside is what egui itself says, so it holds at every zoom of the device strip. Keys that arrive in the frame of the press still go to the field; then it is left one frame later. | Working |
| Numbers that are stored on leaving the box | `studio_drum_rack.rs`, `studio_arrangement.rs` | The fades of a pad and the BPM of a tempo point are stored when their box loses the keyboard. The press or Tab that takes it can begin the next edit, so the number closes as its own step at once (`close_left_number`). | Working |
| Copied channels and automation points | `studio_channel_clipboard.rs`, `studio_automation.rs` | A copy leaves "rusty channels · 1" or "rusty automation points · 2" on the system clipboard, as a clip copy leaves "rusty clips · 1". The window hands Ctrl+V on only when there is text there. | Working |

Decisions, and why:

- **The clipboard rule is the one for clips.** A copy inside Rusty takes the place of what was on the system clipboard, with a short description. Nothing else is written there.
- **Half a second** ends a turn with the arrow keys. A held key counts as held, so the longer pause of the keyboard before it repeats does not split it.
- **Moving a device with the arrow keys on its grip** follows the same rule: quick moves are one step.
- **The wheel** makes the steps it makes on a knob without the keyboard. Nothing was added for it.
- **Edits that finish later** (a plug-in that answers, a decoded sample, a choice in a menu) change the song in one frame each, and where a plug-in's state arrives first the code already takes it into the earlier state (`absorb`). They need nothing open. I read every such path; no new test for them, the existing ones pass.
- **Every copy in the editor was looked at.** Ctrl+V knows four things: clips (copied in three places), notes, channels and automation points. The first two already left a text. Take lanes, markers, pads, devices and patterns have no copy; "copy A to B" of a preset and the credits' "copy" do not use Ctrl+V in Rusty.
- **No existing test was changed.**

What the review found in `7fdffbb`, each written as a failing test first:

1. On a zoomed strip a click between two digits counted as a press outside. The number was stored and the next digit replaced it. Fixed; tested at three panel heights, and a drag across the digits too.
2. A digit, Backspace or Space in the same frame as the press was lost to the field and acted on the song: Backspace deleted the clip. Fixed.
3. Tab and a digit at once: did not fail for Tab, failed for Shift+Tab, where the first digit joined the number before. Fixed.
4. Ctrl+Z within the half second after an arrow key: did not fail; the test is kept as a guard.

## 2. Current state and screenshots

The first three from the release build of `d73d6da`, the last from that of `8f2e0d3`, on a private X server and a private sound server, with a throwaway home, 1540x940, and the test song of X2.

![TUNE turned, Delete, Ctrl+Z, Ctrl+Z](one-undo-step/knob-delete-two-undos.webp)

SNARE clicked and TUNE turned to +8.0 st. Delete empties the pad. The first Ctrl+Z brings the sound back and TUNE stays at +8.0. The second puts TUNE back to +0.0.

![Two pads deleted, Ctrl+Z, Ctrl+Z](one-undo-step/two-pads-two-undos.webp)

SNARE and CLAP deleted: 14 of 16 pads, then 15, then 16.

![A channel copied and pasted with an empty system clipboard](one-undo-step/channel-paste-empty-clipboard.webp)

![125 typed in a pad fade, a click after the 1, a 0, Enter](one-undo-step/number-in-zoomed-strip.webp)

A device strip below full size: 125, a click after the 1, a 0, Enter. The fade is 1025 ms, and one Ctrl+Z takes it back.

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| New tests before the change | `fits.py test -p daw-ui -- undo_steps a_copied_channel_pastes` | Failed as intended: 8 undo tests (`logs/red-2.log`) and the channel paste (`logs/red-1.log`). |
| The same tests with the old rule put back | two runs, before the review | 11 failed (`logs/red-old-rule-2.log`), among them the wheel guard for its real reason (0 steps against 3) and the tempo point. What stays one step passed: typed number, typed name, TAP, automation write in TOUCH and LATCH, held arrow, quick arrow (also `logs/red-old-rule.log`). |
| Automation points and the findings of the review, before their fix | `logs/red-old-rule-2.log`, `logs/red-review-1.log` | The point copy left nothing on the clipboard. 7 tests for the findings failed: inside a zoomed box by click and by drag, a digit, Backspace and Space with the press, a fade finished with the press, Shift+Tab. |
| With the fixes | the undo step, automation and clipboard tests | 43 passed, 0 failed (`logs/green-8.log`) |
| Clippy on `daw-ui` after the fixes | `-D warnings` | Passed (`logs/clippy-2.log`) |
| Every gate on the final head | format, layout, licences, scripts, workspace Clippy, `rt_no_alloc`, the whole test run | In `gates-final-2/` and in the handoff `B19.md`, because this file is part of that head |
| App, build of `8f2e0d3` | After every edit, undo and redo the song was saved and the file compared with the state it should have. The device strip was zoomed to about 1.4, and once to about 0.7 | All equal. Two or three steps each, back and forth: two pads; TUNE and Delete; TUNE twice and CLEAR; the volume on a channel header twice; the mixer fader twice; three knobs of COMP with its grip in focus; level twice and pan of a chain in a rack; a held Down, four quick Downs and a drag on a drum's volume. One step each: project name, fade number, TAP burst, automation write. |
| App, clipboard | the system clipboard emptied before each copy and read after it | A channel copied by key and by menu, pasted by key and by menu; two points copied by key and by menu, pasted by key. One Ctrl+Z takes each back. |
| App, after typing | a fade typed, then CLEAR or a knob; the last digit, Backspace or Space sent together with the press on the knob; a tempo typed, then the volume knob; Ctrl+Z at once after a held arrow | Nothing lost, two Ctrl+Z, one edit each. 1025 by a click between the digits at both zooms. |
| Listening, sound card | | Not tested |

Logs are in `~/.local/state/rusty-launch-run/b19-20270101/`.

## 4. Known issues and limitations

- A search field loses the keyboard when its list is scrolled by dragging the scroll bar. The wheel does not do that. Before, only a click did.
- Typing a fade and clicking CLEAR so fast that press and release reach Rusty in the same frame loses the typed fade: CLEAR wins. Seen once in the app, with a press of no length from the test tool. With a press of 0.15 s it is kept.
- An edit and a mouse release that reach Rusty in the same slow frame still share a step.
- In a slow frame that holds both the last digit of a fade and the press, a knob that already moves in the very next frame can share its first movement with the fade. Not seen.
- After a typed tempo and a drag, the small box of the tempo point stays open, and an open menu keeps Ctrl+Z: "undo ignored: close the open menu or window first". Escape closes it. As before.
- In the app, two saves took longer than the second the test script waited, one of them 1.6 s by Rusty's own line, while other builds loaded the disk. 28 timed repeats were written at once. The change does not touch when Ctrl+S saves.
- **Not the same gap, for the board:** Ctrl+V pastes points only into a lane with selected points. By the code, after Ctrl+X, and after one paste, nothing is selected, so the next Ctrl+V does nothing. The lane's menu pastes always. Not tried, not changed.

## 5. What remains

The owner's look: turn a pad's knob, delete the pad, press Ctrl+Z twice.

## 6. Git state and deliverables

- Branch `claude/b19-one-undo-step`, base `782ee54a52e2`. Commits: `0585d5d` (undo), `d73d6da` (clipboard), `7fdffbb` (report), `58c8ed8` (automation points), `8f2e0d3` (the findings of the review), then this report again. The exact head and tree are in the handoff.
- Committed: yes. Pushed: no.
- No new dependency, no change to the project file, no new field in `Studio`, no raised limit.
- The pictures show only the test song and contain no private details.

## 7. Next-agent handoff

Read `~/Desktop/Rusty-Launch-Reset/run/handoffs/B19.md`. A new control that is held over several frames without the mouse button belongs in `undo_step_stays_open`. To undo this work, revert `8f2e0d3`, `58c8ed8`, `d73d6da` and `0585d5d`; none changes saved data.
