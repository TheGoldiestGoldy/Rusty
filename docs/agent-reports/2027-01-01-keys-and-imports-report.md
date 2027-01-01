# Keys after any click, and each import one undo step

> **Date:** 1 January 2027
> **Goal:** B28. Space and the other shortcuts work right after a click on anything that is not a text field. No key acts on the song behind a question, a menu or an open window. Each import is one undo step.
> **Status:** STATUS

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

CHECKS

## 5. Known limits

- Device knobs take no arrow keys after a click, as before. An arrow then moves the selected clip.
- Tab with nothing focused switches the view and also lights the first control, as before.
- A plug-in's own window belongs to the plug-in and gets every key there.

## 6. Roll back

Revert the commits of this branch. No change to the project file, no new dependency.
