# Keys after any click, and each import one undo step

> **Date:** 1 January 2027
> **Goal:** B28. Space and the other shortcuts work right after a click on anything that is not a text field. No key acts on the song behind a question, a menu or an open window. Each import is one undo step.
> **Status:** Implemented, tested locally and seen in the compiled app. Not reviewed, not merged, not installed.

## 1. Who gets a key

One function decides, `Studio::key_owner` in `studio_keys.rs`. It asks in this order: a text field, what is in front, the widget with the keyboard, the song.

| The keyboard is in | It keeps | All else |
| :-- | :-- | :-- |
| A text field or number box | what is typed | nobody, except save, open, search and help |
| A question, menu, dialog or Settings | its own keys | nobody |
| Something reached with Tab | Space, Enter, Tab, arrows | the song |
| The library, clicked | arrows, Enter; Space while the pointer is there and the song is stopped, or after its arrows were used | the song |
| The drum pads, clicked | their letters and digits | the song |
| The grip of a device, clicked | arrows | the song |
| A volume knob of the step grid, clicked | arrows, Home, End, Page keys | the song |

egui itself presses the widget that has the keyboard on Space and Enter. No shortcut check stops that. So a widget behind a window loses the keyboard at the next key other than Tab, before anything is drawn.

## 2. Two choices a musician can notice

- **Delete and Ctrl+X after a click in the library delete nothing, and Rusty says so.** He looks at the lit sound, and the selected clip may be out of view.
- **Space does not play behind Settings or a dialog, and Rusty says why.** Undo already worked that way.

## 3. Imports

Each drop closes the undo step before and after it. Returns are put in order before a step closes, so undo no longer gets stuck when the song has a return.

## 4. Checks

| What | Result |
| :-- | :-- |
| The walk, `no_key_changes_the_song_behind_anything_open` | 17 things in front (three kinds of questions, note tool, dialogs, Settings, menus, a window no list names), each with five places for the keyboard behind it and the whole keyboard with four sets of modifiers. Nothing in the song changes. Four of them also key by key with MUTE behind. |
| The riskiest case: a question is open and MUTE behind it has the keyboard | `enter_answers_the_question_and_presses_nothing_behind_it`: Enter answers, MUTE stays as it was. Without letting go, Enter pressed MUTE and the question stayed. |
| Counter-check | With nothing open the same keys do their work, and a MUTE key reached with Tab takes Space. |
| Red first | The repairs were taken out in two rounds: 5 and 8 tests failed. |
| App, release build of `67f903f`, private display | Right after a click on a sound: Space plays, M adds a marker, Delete says "delete ignored: click what you want to delete first". Behind the remove question: Space, M, Ctrl+D, arrows, L, K and Tab change nothing. Behind Settings: Space says "play ignored: close the open menu or window first". Enter in the question removes the channel, and one Ctrl+Z brings it back. "." and Delete take the marker and not the clip. |
| App, imports | Three files dropped from the file manager with the cursor in the search field: one Ctrl+Z each. A sound dropped above a return: gone after one Ctrl+Z, and undo does not get stuck. |
| Every gate on the final head | In the handoff `B28.md`, because this file is part of that head. |

![A question, and Settings with the line about Space](keys-and-imports/question-and-settings.webp)

![After a click on a sound: the song plays, and Delete says why it does nothing](keys-and-imports/after-a-click-on-a-sound.webp)

Two existing tests were adapted. `history_noop_and_failed_steps_do_not_reject_pending_midi_drop` expected no undo step after a drop: now the drop is one. `velocity_select_all_clears_obsolete_band_span` pressed Ctrl+C in the same frame in which its menu window still counted as open: it now waits one frame.

Not tried in the app: the Session and the mixer by hand, the marker list with Tab, two quick drags onto Session slots (covered by a test), sound, and the owner's own desktop.

## 5. Known limits

- Device knobs take no arrow keys after a click, as before. An arrow then moves the selected clip.
- Tab with nothing focused switches the view and also lights the first control, as before.
- A plug-in's own window belongs to the plug-in and gets every key there.

## 6. Roll back

Revert the commits of this branch. No change to the project file, no new dependency.
