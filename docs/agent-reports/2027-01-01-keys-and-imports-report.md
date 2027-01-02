# Rustie Agent Report: 1 January 2027 / Keys after any click, and each import one undo step

> **Status:** Implemented, tested locally and seen in the compiled app. Review 1 by B28Review asked for changes on `8e54b45`: four must fix and four may fix. All eight are in this head, and review 2 approved `444a958`. The merge call then asked for three last fixes, and the coordinator decided on Space (D045). They are in `9e745a4`. KeysReview found no must fix there and asked for two small points, which are in this head. Not merged, not installed.
> **Workspace:** `~/checkouts/q07-notes`, branch `claude/b28-keys-and-imports`
> **Agent and date:** Q07Writer, 1 January 2027; the fixes after the merge call by X6Writer, 2 January 2027

## 1. What I implemented

Board item B28. Space and the other shortcuts work right after a click on anything that is not a text field. No key acts on the song behind a question, a menu or an open window. Each import is one undo step.

One function decides who gets a key, `Studio::key_owner` in `studio_keys.rs`. It asks in this order: a text field, what is in front, the widget with the keyboard, the song.

| The keyboard is in | It keeps | All else |
| :-- | :-- | :-- |
| A text field or number box | what is typed | nobody, except save, open, search and help |
| A question, menu, dialog or Settings | its own keys | nobody. Only Space still stops a song that plays or records |
| Something reached with Tab | Space, Enter, Tab, arrows | the song |
| The library, clicked | arrows, Enter; Space while the song is stopped and the pointer is there or its arrows were used | the song |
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
| A held arrow (merge call, 1) | `studio_keys.rs`, `studio_browser.rs` | The walk notes the row it reached as known. Before, the row counted as new in the next frame, so an arrow that came at once went to egui and left the menu. In the library list a held arrow stayed, but the second of two presses in one slow frame was lost. Now each press counts. | Working |
| "export complete" (merge call, 2) | `studio_menu.rs` | It opens by itself and asks nothing, so it stands beside the edit like the progress. | Working |
| Space stops (D045) | `studio_keys.rs`, `studio.rs` | `key_owner` gives Space to the song while it plays or records, whatever is in front. Only a text field and a control in front that was reached with Tab keep it. "play ignored" appears only when nothing plays, and not when a held Space repeats. | Working |
| Windows that ask for a name (KeysReview) | `studio_keys.rs` (`name_field`), `studio_track_management.rs`, `studio_presets.rs`, `studio_mastering.rs`, `studio_persistence.rs` | The name field of a channel, a preset, the master chain and a template has the keyboard from the frame in which the window opens, with the old name selected. Before, the first Space of a name stopped a running take. Enter confirms in all four, Escape cancels, Tab leaves the field. The marker name and the tags did it already. | Working |

Two choices a musician can notice: Delete and Ctrl+X after a click in the library delete nothing, and Space does not start the song behind Settings or a dialog. Rusty says why both times.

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

The fixes after the merge call, on the release build of `9e745a4` (`Rusty v0.1.0-dev (9e745a407273)`, sha256 `f9d898b3…`), script `rig2/b28d.py`, output in `d1/`:

| Case | What was done | Seen |
| --- | --- | --- |
| A held arrow | FILE and PLUGINS opened with the keys, arrow down held for two seconds, then arrow up for two seconds | The light runs to the last row and stays, then to the first row and stays. One more arrow goes on from there |
| | The same in the library list, all four arrows | The light stays in the list. The selected clip stays where it is |
| Space behind a menu, the remove question and Settings | The song plays, the window opens, Space twice | The first Space stops the song, the second does not start it. Behind Settings Rusty says why |
| "export complete" | A real export to a WAV, then Space four times and M | Starts, stops, starts, stops. A marker comes |

A name typed while a take runs, on the release build of `0235a4d` (sha256 `cb6a8cb0…`), script `rig2/b28e.py`, output in `e1/`: "rename channel…" from the right-click menu, "my lead" typed at once, then Enter. The take went on, the channel is called "my lead", and the take was kept at the next Space. The same with Escape: the take went on and the old name stayed.

Two notes on the scripts, as in the first round. The second of two drops onto empty space landed on the editor; two drops above a return are covered by the test. The last step of the "behind" case runs behind Settings, which Escape does not close, as on main.

Tests only, not seen in the app: Escape that calls off a take before it begins, Ctrl+X on a lit marker, the progress window of an export, Space that stops a take behind Settings, the two menus of the channel editor and the list of kits.

![The Devices window with EPN-1: Space plays the song](keys-and-imports/devices-window.webp)

![FILE walked with the arrow keys: one press, ten, fourteen, four more, and back at the top](keys-and-imports/menu-walk.webp)

![A take into a slot: the VIEW menu is open, Escape has closed it and the recording goes on, and the clip is there](keys-and-imports/take-and-escape.webp)

![After an arrow in the library list: Space plays the lit sound, Enter loads it](keys-and-imports/library-arrows.webp)

![FILE opened with the keys, after arrow down was held for two seconds, and after arrow up](keys-and-imports/held-arrow.webp)

![Settings after the Space that stopped the song, and after the next one. Right: the song plays beside "export complete"](keys-and-imports/space-stops.webp)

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
| A held arrow (merge call) | FILE, PLUGINS and the list of kits, which scrolls: an arrow in each of several neighbouring frames, down past the last row and up past the first, and two presses in one frame. The library list the same, in three directions | Every row is reached, one per frame, and the keyboard never leaves |
| Space (D045) | 17 things in front, with MUTE behind: Space while the song plays, a held Space, then Space again. A control of Settings and FILE reached with Tab. A take behind Settings. Both windows of an export | It stops and never starts behind them, and presses nothing. Text fields and controls reached with Tab keep it |
| Names (KeysReview) | `a_window_that_asks_for_a_name_takes_the_typing_at_once`: five windows, each opened while a take runs, "my lead" typed from the next frame on, then Enter or Escape | The name is whole, the take goes on, Enter confirms, Escape cancels. Failed first in `logs/red-8.log` |
| Escape and a take (finding 3) | A take into a slot, running and not yet begun, each with nothing, a menu, a question, Settings and the search field in front. A queued recording with Settings in front | Only the take that has not begun is called off, and only with nothing in front |
| The library list (finding 4) | Three arrows in each direction after a click on a sound, a pad and a grip, with the exact owner of the keyboard after each | It stays where it was |
| Imports | Three files with the cursor in the search field, sounds above a return, two quick MIDI drags onto Session slots | One undo step each |
| Red first | The repairs taken out again | `logs/red-5.log` to `red-7.log`: 6 tests fail without the fixes after the merge call. `logs/red-3.log`: 9 tests fail without the repairs of the review. The list of kits failed first in `logs/r8.log` to `r11.log`, before it scrolled. `logs/red-4.log`: 3 tests fail without the newest ones (Tab and Space in one frame, the ground of a menu, Escape out of a text field) |
| Release | `cargo build --release --locked -p daw-ui -p daw-plugin-host` through `fits.py` | Passed on `dfe6e67` |
| App launch/UI | Private display, see section 2 | Verified |
| Audio output | Private sound server only. A held letter was measured at its output, nobody listened | Not tested by ear |

Existing tests that changed: `history_noop_and_failed_steps_do_not_reject_pending_midi_drop` (a drop is now one step), `velocity_select_all_clears_obsolete_band_span` (waits one frame after its menu window), and `record_pressed_while_the_input_opens_starts_once_when_it_is_ready` (Escape for Settings now leaves the queued recording alone, and Escape with nothing open still calls it off). No existing test expected Escape to end a running take in a slot. One test of this branch changed with D045: `space_stays_with_the_library_once_he_uses_its_arrows` expected that Space leaves a playing song alone after the arrows of the library were used. Now it stops the song first. One test of `main` changed with D045 too: `time_signature_popup_owns_tab_and_space_until_closed` is now `time_signature_popup_keeps_tab_and_a_reached_choice_keeps_space`. It came with pull request 437 (`410b2e0`), so that Tab and Space work inside the picker, and it also held that Space does not stop the song while the picker is open. By D045 Space always stops the song: with no choice reached it does so now, the picker stays open and the meter stays. What pull request 437 wanted is asserted in the same test for the first time: a choice reached with Tab is picked with Space and the song goes on. That part fails when the rule about Tab is taken out (`logs/mutant-1.log`).

## 4. Known issues and limitations

- While a file window is open, Rusty takes no key but Escape, as before. So Space does not stop the song there.
- At a number box in a menu, up and down stay in the box, and Tab goes on. That is B44.
- In a menu opened with the mouse, the first Tab reaches the ground of the menu and not a row, as before. Space stops a playing song there, because the ground is no control. Until this head it did nothing there, in menus and in questions (`logs/red-9.log`). The next Tab reaches the first row.
- A note of the key layout in Settings that waits for its key is forgotten when Settings closes. Before this head it went on waiting: no key worked with nothing open, and the first key after Settings opened again became that note's (`logs/red-10.log`).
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
- Committed: Yes. Pushed: up to `444a958`, in pull request 452, a draft. The later commits are not.
- New artifacts: the pictures in `docs/agent-reports/keys-and-imports/`.
- Secret and privacy checks: the pictures show a private display with test files only.

## 7. Next-agent handoff

Read `~/Desktop/Rusty-Launch-Reset/run/handoffs/B28.md`. A new shortcut asks `song_gets` or `keys_taken`, never `wants_keyboard_input`. A new window is in front by itself. One that only stands beside the song goes into `stands_beside_the_edit` in `studio_menu.rs`. To roll back, revert the commits of this branch. There is no change to the project file and no new dependency.
