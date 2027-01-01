# Rustie Agent Report: 1 January 2027 / Keys after any click, and each import one undo step

> **Status:** Implemented, tested locally and seen in the compiled app. Review 1 by B28Review asked for changes on `8e54b45`: four must fix and four may fix. All eight are in this head, and the recheck is open. Not merged, not installed.
> **Workspace:** `~/checkouts/q07-notes`, branch `claude/b28-keys-and-imports`
> **Agent and date:** Q07Writer, 1 January 2027

## 1. What I implemented

Board item B28. Space and the other shortcuts work right after a click on anything that is not a text field. No key acts on the song behind a question, a menu or an open window. Each import is one undo step.

One function decides who gets a key, `Studio::key_owner` in `studio_keys.rs`. It asks in this order: a text field, what is in front, the widget with the keyboard, the song.

| The keyboard is in | It keeps | All else |
| :-- | :-- | :-- |
| A text field or number box | what is typed | nobody, except save, open, search and help |
| A question, menu, dialog or Settings | its own keys | nobody |
| Something reached with Tab | Space, Enter, Tab, arrows | the song |
| The library, clicked | arrows, Enter; Space while the pointer is there and the song is stopped, or after its arrows were used | the song |
| The drum pads, clicked | their letters and digits | the song |
| The grip of a device, clicked | arrows | the song |
| A volume knob of the step grid, clicked | arrows, Home, End, Page keys | the song |

| Area | Files in `crates/daw-ui/src` | Change | Status |
| --- | --- | --- | --- |
| The rule and its readers | `studio_keys.rs`, `studio.rs`, `studio_browser.rs`, `studio_session.rs`, `studio_piano_tools.rs`, `studio_markers.rs`, `studio_device_remove.rs`, `studio_mastering.rs`, `studio_midi_input.rs`, `studio_midi_lane_clips.rs`, `studio_instruments.rs`, `studio_channel.rs`, `studio_steps.rs`, `studio_drum_rack.rs` | Every shortcut asks the one function. | Working |
| Behind a window | `studio_keys.rs` | egui itself presses the widget that has the keyboard on Space and Enter. So a widget behind a window loses the keyboard at the next key other than Tab, before anything is drawn. Tab and Space in one slow frame press nothing behind it either. | Working |
| Windows beside the song (review 1, finding 1) | `studio_menu.rs`, `studio_devices.rs`, `studio_device_strip.rs` | The Devices window stands beside the song on every page, also where the face of a synth is drawn in an area of its own. The progress of an export stands beside it too (may fix c). | Working |
| Menus opened with a key (finding 2) | `studio_keys.rs`, `ember_grid.rs` | An arrow goes to the next row of the menu, or stays on the last one. egui would take the nearest widget on the screen, which can lie behind the menu. A row of a list that scrolls comes into view. | Working |
| Escape (finding 3, D042) | `studio_keys.rs`, `studio_session.rs`, `studio_recording.rs` | `escape_is_free` beside `key_owner`. A running take is never touched. A take that has not begun, and a queued one, are called off only when nothing was in front and no text field had the keyboard when the frame began. The other readers of Escape end a drag of the mouse that is under way, close their own window or stop a preview: read, and left as they are. | Working |
| The library list (finding 4) | `studio_keys.rs` | The list keeps the keyboard when it gets an arrow. | Working |
| Arrows and undo (may fix a) | `studio_undo_steps.rs` | Only an arrow that goes to the widget counts as a turn of it. Arrows that move a clip are one step each. | Working |
| Ctrl+X and a lit marker (may fix b) | `studio_piano_tools.rs` | It takes the marker, as Delete does. | Working |
| Imports | `studio_library_dnd.rs`, `studio_session.rs`, `studio_undo_steps.rs` | Each drop closes the undo step before and after it. Returns are put in order first. | Working |

Two choices a musician can notice: Delete and Ctrl+X after a click in the library delete nothing, and Space does not play behind Settings or a dialog. Rusty says why both times.

## 2. Current state and real screenshots

All from the compiled app on a private display with a private sound server.

Build `dfe6e67` (`Rusty v0.1.0-dev (dfe6e67a241b)`, sha256 `a2275cc1…`) on a screen of 1540 x 940. The commits after it hold only words and pictures. Scripts: `rig/b28.py`, `rig2/b28r.py` (the reviewer's) and `rig2/b28c.py` in `~/.local/state/rusty-launch-run/b28-20270101/`. Outputs in `a3/`, `c1/` and `c3/` there.

| Case | What was done | Seen |
| --- | --- | --- |
| Devices window (finding 1) | A synth dragged onto the track, the window opens, Space | The song plays |
| Letters with that window open | A held, Z held, K and then A held, measured at the private output | 0.069, 0.061 and 0.061. With nothing held: 0.0 |
| Menus (finding 2) | Tab and the arrows to PLUGINS and to FILE, Space, 18 times arrow down, 20 times arrow up, Enter | Each row is lit in turn, 6 of 6 and 14 of 14. The last row and the first row stay lit. Enter presses the lit row |
| A take into a slot (finding 3) | While it records: Escape with nothing open, Escape that closes the VIEW menu, that closes the remove question, that leaves the search field. Then Space | The recording goes on each time, and the clip is in the slot |
| Library list (finding 4) | A sound clicked, then eight arrows | The light moves in the list each time |
| | One arrow, then Space, Enter or arrow right | The lit sound plays and the song does not. The lit sound is loaded onto the track. The selected clip stays where it is |
| After a click on a sound | Space, Delete, M, Ctrl+Z | The song plays. Nothing is deleted, and Rusty says why. A marker comes, and goes again |
| Behind the remove question and Settings | Space, M, Ctrl+D, arrows, L, K, Tab | The song is the same. Settings says why |
| Enter in the remove question | With and without a walk with Tab before | The channel goes, Ctrl+Z brings it back |
| Imports | Three drops from the file manager, with the cursor in the search field and without | Three clips. Three Ctrl+Z leave 2, 1 and 0 |
| | A sound onto empty space above a return | The new channel is above the return. One Ctrl+Z takes it away |
| Markers | "." to the marker and Delete, with and without a click on a sound before | The marker goes, the clip stays |

Two notes on the scripts, as in the first round. The second of two drops onto empty space landed on the editor; two drops above a return are covered by the test. The last step of the "behind" case runs behind Settings, which Escape does not close, as on main.

Tests only, not seen in the app: Escape that calls off a take before it begins, Ctrl+X on a lit marker, the window of an export, the two menus of the channel editor and the list of kits.

![The Devices window with EPN-1: Space plays the song](keys-and-imports/devices-window.webp)

![FILE walked with the arrow keys: one press, ten, fourteen, four more, and back at the top](keys-and-imports/menu-walk.webp)

![A take into a slot: the VIEW menu is open, Escape has closed it and the recording goes on, and the clip is there](keys-and-imports/take-and-escape.webp)

![After an arrow in the library list: Space plays the lit sound, Enter loads it](keys-and-imports/library-arrows.webp)

![A question, and Settings with the line about Space](keys-and-imports/question-and-settings.webp)

![After a click on a sound: the song plays, and Delete says why it does nothing](keys-and-imports/after-a-click-on-a-sound.webp)

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format, layout, licences, script tests, Clippy, `rt_no_alloc`, whole test run | `rig/gates.sh` on the final head | In the handoff `B28.md`, because this file is part of that head |
| Key and undo tests | `fits.py test -p daw-ui -- keys_after_click undo_steps record_start` | 75 passed on `dfe6e67` |
| Keys behind anything open | `no_key_changes_the_song_behind_anything_open`: 17 things in front, five places for the keyboard behind them, the whole keyboard with four sets of modifiers, once without and once with Tab and Escape. Four of them also key by key, each key twice, with MUTE behind | Nothing in the song changes |
| Devices window (finding 1) | Every page: Space, a note on the letters, K and a note, Ctrl+Z. Behind Settings: every control of every page with Space and an arrow | The keys work beside it, and nothing is pressed behind Settings |
| Menus (finding 2) | FILE, EDIT, VIEW, PLUGINS, + AUTOMATION, instrument automation, rack output, the kits of the drum rack and the presets of a device: every row down and up, two more presses at each end, then sideways. The rows are counted | The keyboard stays in the menu and reaches every row. The presets stand in two lines: one of each line |
| Escape and a take (finding 3) | A take into a slot, running and not yet begun, each with nothing, a menu, a question, Settings and the search field in front. A queued recording with Settings in front | Only the take that has not begun is called off, and only with nothing in front |
| The library list (finding 4) | Three arrows in each direction after a click on a sound, a pad and a grip, with the exact owner of the keyboard after each | It stays where it was |
| Imports | Three files with the cursor in the search field, sounds above a return, two quick MIDI drags onto Session slots | One undo step each |
| Red first | The repairs taken out again | `logs/red-3.log`: 9 tests fail without the repairs of the review. The list of kits failed first in `logs/r8.log` to `r11.log`, before it scrolled. `logs/red-4.log`: 3 tests fail without the newest ones (Tab and Space in one frame, the ground of a menu, Escape out of a text field) |
| Release | `cargo build --release --locked -p daw-ui -p daw-plugin-host` through `fits.py` | Passed on `dfe6e67` |
| App launch/UI | Private display, see section 2 | Verified |
| Audio output | Private sound server only. A held letter was measured at its output, nobody listened | Not tested by ear |

Existing tests that changed: `history_noop_and_failed_steps_do_not_reject_pending_midi_drop` (a drop is now one step), `velocity_select_all_clears_obsolete_band_span` (waits one frame after its menu window), and `record_pressed_while_the_input_opens_starts_once_when_it_is_ready` (Escape for Settings now leaves the queued recording alone, and Escape with nothing open still calls it off). No existing test expected Escape to end a running take in a slot.

## 4. Known issues and limitations

- Device knobs take no arrow keys after a click, as before. An arrow then moves the selected clip.
- Tab with nothing lit switches the view and also lights the first control, as before.
- A plug-in's own window gets every key there. Not tried.
- Escape and a running audio take in a Session slot go through the same line of code. Tried with a MIDI take only.
- By the code, Escape that closes a menu also closes the marker list, as before. B26 gives the list its own Escape.
- Delete and Ctrl+Z now also work while a song is exported. The export holds its own copy of the song, so the files do not change.
- A menu that is taller than the window does not scroll, as before. Only lists with a scroll bar do.

## 5. What remains: next priorities

- P1: B26 gives the marker list its Escape. It can ask `escape_is_free`.
- P2: X3 brings a list of shortcuts that can be changed. `key_owner` is the place it asks.

## 6. Git state and deliverables

- Branch `claude/b28-keys-and-imports`, base `main` `0e4c64500ca7`, merged in without a rebase. The exact head and tree are in the handoff.
- Committed: Yes. Pushed: No.
- New artifacts: the pictures in `docs/agent-reports/keys-and-imports/`.
- Secret and privacy checks: the pictures show a private display with test files only.

## 7. Next-agent handoff

Read `~/Desktop/Rusty-Launch-Reset/run/handoffs/B28.md`. A new shortcut asks `song_gets` or `keys_taken`, never `wants_keyboard_input`. A new window is in front by itself. One that only stands beside the song goes into `stands_beside_the_edit` in `studio_menu.rs`. To roll back, revert the commits of this branch. There is no change to the project file and no new dependency.
