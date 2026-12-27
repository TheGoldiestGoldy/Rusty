# Rustie Agent Report: 27 December 2026 / Unsaved work survives closing, crashes and a second window

> **Status:** Implemented.
> **Workspace:** `Rusty-wt/save-safety`
> **Agent and date:** Claude Opus 5.6, 27 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Closing | `studio_close.rs`, `studio_persistence.rs`, `studio.rs` | Closing with unsaved work asks to save, discard or cancel. The window closes only after the save has really finished. It stays open when the save fails, and during a take, an export or a track print. | Working |
| Forced close | `studio_persistence.rs` | When the desktop ends Rusty without the question, it autosaves and leaves the session lock, so the next start offers the work. | Working |
| Autosaves | `studio_recovery.rs`, `studio_persistence.rs` | Unsaved work has a folder of its own per session. Rotation leaves a folder alone while it holds another session's lock. Folders from earlier versions are still found. | Working |
| Two windows | `studio_project_file.rs`, `studio_recovery.rs`, `studio_boot.rs` | A project that another live window holds opens read-only. Rusty asks before it replaces a file that something else changed, and checks again just before the write. | Working |
| Older projects | `studio_project_file.rs`, `migrate.rs` | The first save that changes a file's format version copies the original into `backups/`. If that copy fails, the original is not replaced. | Working |
| Plug-in values | `plugin_state.rs`, `model.rs`, `snapshot.rs`, `studio_plugin_hand_set.rs` | A value set by hand while its plug-in was not running is now in the project file, in autosaves and in templates. | Working |

The UI files are in `crates/daw-ui/src/`, the others in `crates/daw-core/src/`.

**Format:** one new optional field, `pending_plugin_values`. The schema version is unchanged, and old projects open as before. A Rusty from before this change ignores the field, so opening and saving the song there drops those values.

## 2. Current state and real screenshots

![The question in the running app](save-safety/close-prompt.png)

A debug build in a private X server with its own home folder, software rendering and no sound devices:

| Action | Observed |
| --- | --- |
| Close request, nothing unsaved | Closed at once, exit code 0 |
| Close request with a new track | The question appeared, the app stayed open |
| Second close request | The question stayed |
| Escape, and the cancel button | The question closed, the track was still there |
| Discard | Closed, exit code 0, no autosave or lock left |

**Design.** Surface: pop-up. It reuses the layout, words and buttons of the New Project question, which now shares its code. The design skill asks for undo or hold instead of new confirmation dialogs. Neither works here, because the app is gone afterwards, and the owner asked for this question.

| Rubric row | Score |
| --- | --- |
| 3 one-frame response | 2 |
| 6 shallow navigation | 2 |
| 8 no fuzz | 2 |
| 9 palette | 1: the buttons use the app's existing red text |
| 10 type and copy | 2 |
| 11 performance | 2: no repaint while it waits |

11 of 12 for the rows that apply. Rows 1, 2, 4, 5, 7 and 12 do not apply to a dialog.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Tests of the changed crates | `test-local.py -p daw-ui -p daw-core -p daw-plugin-host -p rusty-test-clap` | 2,652 passed, 0 failed |
| Clippy 1.97.0 | `-p daw-core -p daw-ui --all-targets -- -D warnings` | Passed |
| Format, source layout, licences, script tests | The commands in `AGENTS.md` | Passed |
| Engine, release and PipeWire tests | No engine source changed | Not run locally, hosted checks cover them |
| Real plug-in process | A knob turned with no worker running, then a save or a quit, then the file opened again | The plug-in plays at the value, in a channel and in a rack |
| App launch/UI | Section 2 | Verified |
| Save button in the running app | Opens the desktop's file dialog, which the sandbox lacks | Not tested. Automated tests cover the save and close path. |
| Audio output | | Not tested |

Seven older tests said that a value set while the plug-in was not running must stay unsaved. They now say that the saved file holds it.

## 4. Known issues and limitations

- A MIDI take or Session performance that a forced close cuts off is not turned into clips. A normal close is refused during a take.
- Two windows that open the same file in the same instant can both open it for writing. The check before the second save then asks.
- Killing the process cannot run any of this. The last autosave, at most about a minute old, is offered as before.

## 5. What remains: next priorities

- P1: plug-in states above 256 KiB are still not saved. That is a separate change.

## 6. Git state and deliverables

- Branch `claude/save-safety`, from `dee9c93`.
- Secret and privacy checks: read the diff and the screenshot. Neither has private paths or names.

## 7. Next-agent handoff

`has_unsaved_work()` is the one question to ask before anything drops a project. `dirty` alone misses plug-in values.
