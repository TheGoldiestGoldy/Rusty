# Rusty Agent Report: 2027-01-01 / One Ctrl+Z takes back one step, and a copied channel always pastes

> **Status:** Implemented, tested locally and seen in the compiled app. Not reviewed yet, not pushed, not merged, not installed.
> **Workspace:** `~/checkouts/b19-undo`, branch `claude/b19-one-undo-step`, base `main` `782ee54a52e2`
> **Agent and date:** Claude (omp), writer B19Writer, 1 January 2027. Board item B19.

## 1. What I implemented

Paths are relative to `crates/daw-ui/src/`.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| When an undo step stays open | `studio_undo_steps.rs` (new), `studio.rs`, `studio_history.rs` | Before, a step stayed open while any widget had the keyboard (`ctx.wants_keyboard_input()`), so after a click on a drum pad every later edit joined one step. Now it stays open only for what is held: the mouse button, a TAP burst, a LATCH write, a text field or number box while it is typed in, and a turn with the arrow keys. | Working |
| Arrow keys on a focused knob | `studio_undo_steps.rs` | A held key, or presses less than half a second apart, are one step. A longer pause, another key, the wheel or a press of the mouse ends it, before the next edit is made. | Working |
| Leaving a text field | `studio_undo_steps.rs` | A press of the mouse outside the field takes the keyboard from it. egui does that only for a click, not for a drag. After typing a number and turning two knobs, both turns joined one step and Ctrl+Z went to the field. | Working |
| Numbers that are stored on leaving the box | `studio_drum_rack.rs`, `studio_arrangement.rs` | The fades of a pad and the BPM of a tempo point are stored when their box loses the keyboard. That press can begin the next edit, so the number closes as its own step at once (`close_left_number`). | Fade: working. Tempo point: same call, not tested |
| Copied channels | `studio_channel_clipboard.rs` | `copy_channels` leaves "rusty channels · 1" on the system clipboard, as a clip copy leaves "rusty clips · 1". The window hands Ctrl+V on only when there is text there. | Working |

Decisions, and why:

- **The clipboard rule is the one for clips.** A copy inside Rusty takes the place of what was on the system clipboard, with a short description. Nothing else is written there.
- **Half a second** ends a turn with the arrow keys. A held key counts as held, so the longer pause of the keyboard before it repeats does not split it.
- **Moving a device with the arrow keys on its grip** follows the same rule: quick moves are one step.
- **The wheel** makes the steps it makes on a knob without the keyboard. Nothing was added for it.
- **Edits that finish later** (a plug-in that answers, a decoded sample, a choice in a menu) change the song in one frame each, and where a plug-in's state arrives first the code already takes it into the earlier state (`absorb`). They need nothing open. I read every such path; no new test for them, the existing ones pass.
- **No existing test was changed.**

## 2. Current state and screenshots

From the release build of `d73d6da` on a private X server and a private sound server, with a throwaway home, 1540x940, and the test song of X2.

![TUNE turned, Delete, Ctrl+Z, Ctrl+Z](one-undo-step/knob-delete-two-undos.webp)

SNARE clicked and TUNE turned to +8.0 st. Delete empties the pad. The first Ctrl+Z brings the sound back and TUNE stays at +8.0. The second puts TUNE back to +0.0.

![Two pads deleted, Ctrl+Z, Ctrl+Z](one-undo-step/two-pads-two-undos.webp)

SNARE and CLAP deleted: 14 of 16 pads, then 15, then 16.

![A channel copied and pasted with an empty system clipboard](one-undo-step/channel-paste-empty-clipboard.webp)

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| New tests before the change | `fits.py test -p daw-ui -- undo_steps a_copied_channel_pastes` | Failed as intended: 8 undo tests (`logs/red-2.log`) and the channel paste (`logs/red-1.log`). |
| The same tests with the old rule put back at the end | one run | 10 failed; the guards passed: typed number, typed name, TAP, automation write in TOUCH and LATCH, held arrow, quick arrow (`logs/red-old-rule.log`). The wheel guard failed there for a mistake in its own set-up, which was then corrected, so it was not seen under the old rule. |
| With the change | the same filter | 17 passed, 0 failed (`logs/green-4.log`) |
| All `daw-ui` tests | `fits.py test -p daw-ui` | 2451 passed, 0 failed (`logs/green-2.log`), before the wheel guard was added |
| Clippy on `daw-ui` | `-D warnings` | Passed |
| Every gate on the final head | format, layout, licences, scripts, workspace Clippy, `rt_no_alloc`, the whole test run | In `gates-final/` and in the handoff `B19.md`, because this file is part of that head |
| App | After every edit, undo and redo the song was saved and the file compared with the state it should have | All equal. Two or three steps each, back and forth: two pads; TUNE and Delete; TUNE twice and CLEAR; the volume on a channel header twice; the mixer fader twice; three knobs of COMP with its grip in focus; level twice and pan of a chain in a rack; a held Down, four quick Downs and a drag on a drum's volume. One step each: project name, fade number, TAP burst, automation write. The first two also without saving in between. |
| App, clipboard | the system clipboard emptied before each copy and read after it | Copy by key and by menu, then Ctrl+V; paste by menu: one new channel each time, and one Ctrl+Z removes it |
| App, after typing | a fade typed, then CLEAR or the threshold knob | Two Ctrl+Z, one edit each |
| Listening, sound card | | Not tested |

Logs are in `~/.local/state/rusty-launch-run/b19-20270101/`.

## 4. Known issues and limitations

- A search field loses the keyboard when its list is scrolled by dragging the scroll bar. The wheel does not do that. Before, only a click did.
- Typing a fade and clicking CLEAR so fast that press and release reach Rusty in the same frame loses the typed fade: CLEAR wins. Seen once in the app, with a press of no length from the test tool. With a press of 0.15 s it is kept.
- An edit and a mouse release that reach Rusty in the same slow frame still share a step.
- **Not changed, for the board:** copied automation points leave nothing on the system clipboard either, so by the code Ctrl+V after them should fail in the same way when it is empty. Not tried.

## 5. What remains

The owner's look: turn a pad's knob, delete the pad, press Ctrl+Z twice.

## 6. Git state and deliverables

- Branch `claude/b19-one-undo-step`, base `782ee54a52e2`. Commits: `0585d5d` (undo), `d73d6da` (clipboard), then this report and a line in the codebase map. The exact head and tree are in the handoff.
- Committed: yes. Pushed: no.
- No new dependency, no change to the project file, no new field in `Studio`, no raised limit.
- The pictures show only the test song and contain no private details.

## 7. Next-agent handoff

Read `~/Desktop/Rusty-Launch-Reset/run/handoffs/B19.md`. A new control that is held over several frames without the mouse button belongs in `undo_step_stays_open`. To undo this work, revert the two commits; neither changes saved data.
