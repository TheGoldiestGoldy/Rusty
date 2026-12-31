# Rusty Agent Report: 2026-12-31 / Deleting, right-click menus, quick keys and the scale highlight

> **Status:** Implemented and tested locally. Not merged or installed.
> **Workspace:** `~/checkouts/q02-gestures-current`, branch `codex/delete-flow-menus-highlight`, from `origin/main` `956b1d7`
> **Agent and date:** Claude (omp), 31 December 2026. An earlier session wrote the first version (commit `a2a6988`). `88f35f7` was reviewed and returned; `79355f7` answered it and came back too; `e001178` answers the second review and the owner's last choices.

## 1. What I implemented

Paths are relative to `crates/daw-ui/src/`.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| Delete questions | `studio_delete_warnings.rs`, `studio_clip_management.rs`, `studio_track_management.rs`, `studio_settings*.rs`, `studio_views.rs` | A tick box stops the questions until Rusty closes. "ask before deleting" in the Edit menu and "delete warnings" in Settings stop them for good. | Working |
| Removing without waiting | `studio_plugin_removal.rs` (new), `studio_plugin_hand_set.rs`, `studio_device_remove.rs`, `studio_plugin_render.rs`, `plugin_state_request.rs` in `daw-engine` (moved out of `live_plugin.rs`, which had reached its line limit) | The plug-ins are asked for their sound at once, a thread collects the answers with one shared limit of 1.2 s, and the removal follows. When a removed plug-in does not answer, Rusty asks whatever the setting. "remove insert" takes the same path. | Working |
| What the keys mean | `studio_arrangement.rs`, `studio_arrange_row.rs`, `studio_session.rs`, `studio_editing.rs`, `studio_markers.rs`, `studio_track_management.rs`, the library files | A right-click highlights what it opens on. Delete and Backspace remove a highlighted marker. Channels hidden in a folded group are never removed by a key. | Working |
| Delete and Backspace | `studio_device_remove.rs`, `studio_piano_tools.rs`, `studio.rs`, `studio_menu.rs` | Neither key reaches the song while a menu or a dialog is open. A held key removes one selection. | Working |
| Quick keys | `studio_keys.rs` (new), `studio.rs` and every file that reads a letter or a Ctrl key | Each key press runs by itself, in order, with the modifiers and other keys that were down when it was pressed. | Working |
| Right-click menus | `studio_menu.rs` and every file with a right-click menu | One shared menu: a head naming the target or counting several, flat rows in Red Hat Mono Medium 12, key caps, a cobalt bar on the pointer row. File, Edit, View and Plugins use the same rows. | Working |
| Scale highlight | `studio_scale_tint.rs`, `studio_piano.rs`, `studio_settings*.rs` | Quiet rows with thin lines in yellow, blue or teal, and a 6 px lamp in a dark socket on each key of the scale. The root row, its lines and its mark stay ember. | Working |

Decisions:

- "Chord highlighting" is the piano roll's HIGHLIGHT key: it lights the rows of the scale. Nothing else in Rusty highlights chords.
- The owner chose the three highlight colours, yellow as the default, and the menu font. Yellow is `rgb(255, 196, 46)`; blue and teal are the ones of the picture he chose from. The rows have 0.105 of the full colour and their lines 0.40 (his choice "A"); blue and teal are as bright as yellow. A line is one physical pixel, and two rows of the scale that touch share one.
- A right-click highlights what it opens on (launch decision D013). A selection of several that contains it stays whole. The open channel strip stays; only a double-click changes it. The clip editor follows the highlighted clip, as it does on a left click.
- A menu acts on what is highlighted, like its keys. On one of several clips or channels every row that makes sense for several acts on all of them, and a row that fits only one names it. Copy, paste and duplicate therefore take several channels now, from the keys too. Copied groups stay empty buses, as before.
- All plug-ins of the channel are asked, because the ones behind a removed device move up and can start again. Only the plug-ins that go can raise the question. A knob turned or a preset loaded after the asking is newer than the answer: it stays unsaved, and a plug-in that can answer is asked once more.
- While a removal waits, another Delete does nothing and says so, Ctrl+Z takes the removal back and frees the plug-ins before a waiting save starts, Play starts, and Save follows the removal. Opening another project drops it.
- The menu inside the clip menu shows no keys, because the keys act on the clip. "create midi clip here" shows none, because Ctrl+I creates one at the playhead.
- A channel inside a folded group counts as on screen while the mixer is open, because the mixer shows it.
- One word, "channel", for the thing a channel menu acts on. "new midi track" and the like keep their names.
- The tick counts when the question is answered with remove, also when the question about a silent plug-in follows. Cancel leaves the questions on.
- History, the marker list, MIDI mappings, the Devices window and JUNE-6's window stand beside the edit, so they don't hold the Delete key. Every other window does, including ones added later.

Existing assertions I changed, because the owner or the launch coordinator asked for the new behaviour:

- `studio_arrange_row_tests.rs`: the #439 test pinned that a right-click leaves the highlight alone. Decision D013 reverses that. It still checks that the panel below stays.
- `studio_device_strip_tests.rs`, a take that starts during the question: the question is now drawn before Enter, because Enter answers only what was painted.
- `studio_menu_tests.rs`: the test of the submenu without keys now opens the real submenu.
- `studio_plugin_start_tests.rs`: the tests about undo and about a stopped plug-in now wait for the removal, which used to happen inside the call.
- `studio_clip_edit_tests.rs` and `studio_channel_clipboard_tests.rs`: `track` and `rename track…` are now `channel` and `rename channel…`.

- `studio_clip_edit_tests.rs`: the clip menu test expected the labels `CLIP ACTIONS`, `copy clip`, `duplicate clip` and `delete clip…`. The rows are now `copy`, `duplicate` and `delete` with their keys, and the head is tested in `studio_menu_tests.rs`. The order it checked is still checked.
- `studio_device_strip_tests.rs`: no assertion changed. The key helper now also lets go of the key, because egui counts a second press without a release as a repeat. New tests were added.

## 2. Current state and screenshots

From the compiled app on a private X server with a private sound server and a throwaway home. The build is `e001178`; the pictures of the question and of the single menus are from `4769312`, where nothing visible changed since. The full pictures are in `~/.local/state/rusty-launch-run/x1-20261231/final-*.png`. "Before" is the installed build of `956b1d7`.

![The clip and channel menus, before and after](delete-flow/menus-before-after.webp)

![Menus on two clips and on two channels](delete-flow/menus-several.webp)

![The highlight, before above and after below](delete-flow/roll-before-after.webp)

![Blue and teal](delete-flow/roll-blue-teal.webp)

![The question with its tick box](delete-flow/question-final.webp)

![Settings, General](delete-flow/settings-general.webp)

Design rubric, dense editor and menus (rows 4, 5 and 7 not applicable): 1 colour wiring 2, 2 live readout 2, 3 response 2, 6 navigation 2, 8 no fuzz 2, 9 palette 2, 10 type and copy 1 (some channel menu rows still have several words), 11 performance not measured, 12 delight 1.

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| New tests, first run | one or more per review finding and per owner request, before the fix | Failed as expected. Guards written after their fix: a song opened, Play pressed, a crash and several channels during the wait; the fit of the longest menu; the mixer name. The submenu test was checked by taking its fix out. |
| Ctrl+S while the window is paused for 0.25 s | the launch run's `shortcut_hitch.py` with the final build, private display and sound | Installed build, as reported by the launch run: 0 of 10 saved, 10 of 10 cut the clip. Now: 10 of 10 saved, none cut. |
| Longest wait of one frame when a channel is removed whose plug-ins never answer | test CLAP in its real worker, debug build | Before: 1.20 s with one plug-in, 3.60 s with three, playing or stopped. After: below 0.4 ms in all four cases; the question comes after 1.21 s. |
| Whole workspace | `python3 scripts/test-local.py`, run through the launch run's `fits.py` | 4037 passed, 0 failed. Storage 55.8 GB, highest 56.0, line 68. |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Real-time audio | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 101 passed, 0 failed, 1 ignored |
| Format, layout, licences, scripts | the commands in `AGENTS.md` | Passed; 101 script tests |
| App, `88f35f7` | tick box, second delete unasked, restart asks again; Edit switch off, restart, still off; Delete and Backspace with undo on a channel, clip, note, effect and instrument | Verified |
| App, this version | right-click on a clip and a channel, the channel menu inside the clip menu, a marker added, removed with Delete and its menu, the delete question, the three colours with their lines and lamps, menus on two clips and two channels, clip and channel menus in a 1280x720 window | Verified |
| Plug-in delete and undo | real worker with the test CLAP, playing and stopped | Automated only |
| Listening, real sound card | none | Not tested |

## 4. Known issues and limitations

- Eight timing tests failed in earlier runs, seven of them also on an unchanged `956b1d7`. The cause was the shell, not the code: it still pointed at the private sound server used for the screenshots, and another job was loading the processor. In a clean shell all of them pass.
- An effect box in the channel strip has no right-click menu, and a right-click on a note deletes the note. Neither changed.
- Drop-down lists that open with a left click, such as + AUTOMATION, keep their plain rows.
- Saving, exporting, bouncing, copying a channel and a few other actions still wait for plug-ins on the interface thread. That is older than this work and is on the launch board.
- Delete does not yet reach a drum pad that has the keyboard, or a part inside a rack. That is the next item, X2.
- Changing the view selects the first clip of the selected track, as before, so Delete then means that clip. It is highlighted and undo brings it back.
- A left click on a clip leaves an earlier selected channel lit, as before. The keys act on the clip.

## 5. What remains

The owner's look at the menus, the highlight and the questions.

## 6. Git state and deliverables

One branch and one pull request. No new dependency and no project file change. Two new preference files, `delete-warnings` and `scale-highlight-colour`. Removing them restores the defaults.

## 7. Next-agent handoff

Open every new right-click menu with `eg_context_menu`. A new dialog holds Delete by itself. A new window that should not must be added to `dialog_or_menu_open`. Remove plug-ins only through `remove_devices` or `remove_tracks`, which keep their sound for undo.
