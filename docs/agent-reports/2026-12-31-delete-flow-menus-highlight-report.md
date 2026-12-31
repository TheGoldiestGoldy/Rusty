# Rusty Agent Report: 2026-12-31 / Deleting, right-click menus and the chord highlight

> **Status:** Implemented and tested locally. Not merged or installed.
> **Workspace:** `~/checkouts/q02-gestures-current`, branch `codex/delete-flow-menus-highlight`, from `origin/main` `956b1d7`
> **Agent and date:** Claude (omp), 31 December 2026. An earlier session wrote the first version (commit `a2a6988`).

## 1. What I implemented

Paths are relative to `crates/daw-ui/src/`.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| Delete questions | `studio_delete_warnings.rs`, `studio_clip_management.rs`, `studio_track_management.rs`, `studio_settings*.rs`, `studio_views.rs` | A tick box stops the questions until Rusty closes. "ask before deleting" in the Edit menu and "delete warnings" in Settings stop them for good. | Working |
| What undo can't restore | `studio_device_remove.rs`, `studio_delete_warnings.rs`, `studio.rs` | When a plug-in does not hand over its latest sound, Rusty asks whatever the setting, and that question has no tick box. A stopped plug-in's latest sound is now stored before it is removed. | Working |
| Delete and Backspace | `studio_device_remove.rs`, `studio_piano_tools.rs`, `studio.rs`, `studio_menu.rs` | Neither key reaches the song while a menu or a dialog is open. A held key removes one selection. A Ctrl+Z pressed and released within one frame undoes instead of zooming. | Working |
| Right-click menus | `studio_menu.rs` and every file with a right-click menu | One shared menu: a head naming the target, flat rows, key caps, a cobalt bar on the pointer row. File, Edit, View and Plugins use the same rows. | Working |
| Chord highlight | `studio_scale_tint.rs`, `studio_piano.rs`, `studio_settings*.rs` | Stronger default rows, a lamp on each key of the scale, five colours in Settings > General. | Working |

Decisions:

- "Chord highlighting" is the piano roll's HIGHLIGHT key: it lights the rows of the scale. Nothing else in Rusty highlights chords.
- The colours are the five timeline colours, so the palette does not grow.
- The keys, and a Ctrl+Z, act on what was highlighted last. A channel and a clip can both look highlighted, as before.
- The tick counts when the delete goes ahead. Cancel leaves the questions on.
- History, the marker list, MIDI mappings, the Devices window and JUNE-6's window stand beside the edit, so they don't hold the Delete key. Every other window does, including ones added later.

Existing assertions I changed, both because the owner asked for the new behaviour:

- `studio_clip_edit_tests.rs`: the clip menu test expected the labels `CLIP ACTIONS`, `copy clip`, `duplicate clip` and `delete clip…`. The rows are now `copy`, `duplicate` and `delete` with their keys, and the head is tested in `studio_menu_tests.rs`. The order it checked is still checked.
- `studio_device_strip_tests.rs`: no assertion changed. The key helper now also lets go of the key, because egui counts a second press without a release as a repeat. New tests were added.

## 2. Current state and screenshots

From the compiled app on a private X server with a private sound server and a throwaway home. The files are in `~/.local/state/rusty-launch-run/x1-20261231/`: `roll-mint.png`, `settings-general.png`, `m-*.png` and `live-*.png`. "Before" is the installed build of `956b1d7`.

![The clip and channel menus, before and after](delete-flow/menus-before-after.webp)

![The highlight and the keys, before above and after below](delete-flow/roll-before-after.webp)

![The question with its tick box](delete-flow/question-final.webp)

Design rubric, dense editor and menus (rows 4, 5 and 7 not applicable): 1 colour wiring 2, 2 live readout 2, 3 response 2, 6 navigation 2, 8 no fuzz 2, 9 palette 2, 10 type and copy 1 (some track menu rows still have several words), 11 performance not measured, 12 delight 1.

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| New tests, first run | the dialog, plug-in-after-stop, unanswering plug-in and quick Ctrl+Z tests before their fixes | Failed as expected |
| Whole workspace | `python3 scripts/test-local.py`, run through the launch run's `fits.py` | 4003 passed, 0 failed. Storage 55.6 GB, highest 55.7, line 68. |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Real-time audio | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 101 passed, 0 failed, 1 ignored |
| Format, layout, licences, scripts | the commands in `AGENTS.md` | Passed; 101 script tests |
| App | tick box, second delete unasked, restart asks again; Edit switch off, restart, still off; mint, restart, still mint; Delete and Backspace with undo on a channel, clip, note, effect and instrument | Verified |
| Plug-in delete and undo | real worker with the test CLAP, playing and stopped | Automated only |
| Listening, real sound card | none | Not tested |

## 4. Known issues and limitations

- Eight timing tests failed in earlier runs, seven of them also on an unchanged `956b1d7`. The cause was the shell, not the code: it still pointed at the private sound server used for the screenshots, and another job was loading the processor. In a clean shell all of them pass.
- A right-click does not select what it opens on, as decided in #439. The key on a row therefore acts on the highlighted item, which can be another one. The menu's head names the item the rows act on.
- An effect box in the channel strip has no right-click menu, and a right-click on a note deletes the note. Neither changed.
- Drop-down lists that open with a left click, such as + AUTOMATION, keep their plain rows.
- A plug-in that hangs can hold the window for its capture time-out when it is removed. That was already so while playing and now also applies when stopped.

## 5. What remains

1. Decide whether a right-click should also select the clip or channel it opens on.
2. The owner's look at the menus, the highlight and the questions.

## 6. Git state and deliverables

One branch and one pull request. No new dependency and no project file change. Two new preference files, `delete-warnings` and `scale-highlight-colour`. Removing them restores the defaults.

## 7. Next-agent handoff

Open every new right-click menu with `eg_context_menu`. A new dialog holds Delete by itself. A new window that should not must be added to `dialog_or_menu_open`.
