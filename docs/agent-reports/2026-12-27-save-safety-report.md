# Rustie Agent Report: 27 December 2026 / Unsaved work survives closing, crashes and a second window

> **Status:** Implemented.
> **Workspace:** `Rusty-wt/save-safety`
> **Agent and date:** Claude Opus 5.6, 27 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Closing | `studio_close.rs`, `studio_persistence.rs`, `studio.rs` | Closing with unsaved work asks to save, discard or cancel. The window closes only after the save has really finished. It stays open when the save fails, and during a take or an export. A save that hangs for 30 seconds no longer blocks it. | Working |
| New, Open and Recover | `studio_persistence.rs`, `studio.rs` | The same question comes before any of them replaces a song with unsaved work, plug-in values included. | Working |
| Forced close | `studio_persistence.rs` | When the desktop ends Rusty without the question, it autosaves and leaves the session lock, so the next start offers the work. | Working |
| Autosaves | `studio_recovery.rs`, `studio_persistence.rs` | Unsaved work has a folder of its own per session. Rotation leaves a folder alone while it holds another session's lock. Folders from earlier versions are still found. Rusty deletes only its own empty folders, and a discarded session's own folder. | Working |
| Recovery | `studio_recovery.rs`, `studio_persistence.rs` | A recovered song is autosaved at once. The crashed session keeps its lock until that autosave exists, so a second crash still offers the song. | Working |
| Two windows | `studio_project_file.rs`, `studio_recovery.rs`, `studio_boot.rs` | A project that another live window holds opens read-only. Rusty asks before it replaces a file that something else changed, and checks again just before the write. | Working |
| Older projects | `studio_project_file.rs`, `migrate.rs` | The first save that changes a file's format version copies the original into `backups/`. If that copy fails, the original is not replaced. | Working |
| Plug-in values | `plugin_state.rs`, `model.rs`, `snapshot.rs`, `studio_plugin_hand_set.rs` | A value set by hand while its plug-in was not running is now in the project file, in autosaves, in templates and in a copied channel. | Working |
| Test runner | `scripts/test-local.py` | Tests get an empty home folder. In the real one they can write only to the checkout and the build folder. | Working |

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
| Tests of the changed crates | `test-local.py -p daw-ui -p daw-core -p daw-plugin-host -p rusty-test-clap` | 2,672 passed, 0 failed, on the merge with `main` at `b3bee19` |
| Clippy 1.97.0 | `-p daw-core -p daw-ui --all-targets -- -D warnings` | Passed |
| Format, source layout, licences, script tests | The commands in `AGENTS.md` | Passed |
| Engine, release and PipeWire tests | No engine source changed | Not run locally, hosted checks cover them |
| Real plug-in process | A knob turned with no worker running, then a save or a quit, then the file opened again | The plug-in plays at the value, in a channel and in a rack |
| App launch/UI | Section 2 | Verified |
| Save button in the running app | Opens the desktop's file dialog, which the sandbox lacks | Not tested. Automated tests cover the save and close path. |
| Audio output | | Not tested |

Seven older tests said that a value set while the plug-in was not running must stay unsaved. They now say that the saved file holds it.

### Independent review

The first review, of `70d9d27`, asked for changes and was right to. It found that the clean-up of old session folders could delete recoverable songs, that a second crash right after a recovery left an empty offer, and that Open and Recover did not ask. It also found one weakened test. All of these are fixed with regression tests, and the test asserts both phases of the lock again.

The second review, of `aad840e`, confirmed those repairs and found two new faults in them. Closing the loading window left a lock, so the next start offered an old autosave. A pasted channel took plug-in values from the moment of the paste, or from another song, instead of the moment of the copy. Both are fixed with regression tests, and so are its four smaller findings.

### Incident: test runs reached the owner's profile

Tests that set no state folder used the real home folder, on `main` too. During this work:

- Seven folders of test songs appeared in `~/.local/share/rustie/autosaves/`. The agent deleted them without asking the owner first, which it should not have done.
- `~/.config/rustie/audio-buffer-frames` was rewritten during a test run and now holds 256. The value before is not known. It was left as it is.

The full record is in the launch plan's `reference/2026-12-27-test-profile-incident.md`. The test runner now prevents this. A checksum of the whole profile before and after the full suite shows no change.

## 4. Known issues and limitations

- A MIDI take or Session performance that a forced close cuts off is not turned into clips. A normal close is refused during a take.
- Two windows that open the same file in the same instant can both open it for writing. The check before the second save then asks.
- Session folders that hold an autosave are kept for good, at most five files each. Nothing clears them yet.
- A backup in `backups/` finds its media only after it is moved beside the project file.
- File → Recover reads up to ten autosaves on the interface thread for their previews. Before, it read five by default. With more than ten unsaved sessions, the oldest are not listed.
- Plain `cargo test` does not isolate the home folder. Only `scripts/test-local.py` does.
- Killing the process cannot run any of this. That includes a logout that sends only a termination signal. The last autosave, at most about a minute old, is offered as before.

## 5. What remains: next priorities

- P1: plug-in states above 256 KiB are still not saved. That is a separate change.

## 6. Git state and deliverables

- Branch `claude/save-safety`, merged with `main` at `b3bee19`. The third review approved the code at `8573858`. After it only one test and this report changed.
- Secret and privacy checks: read the diff and the screenshot. Neither has private paths or names.

## 7. Next-agent handoff

`has_unsaved_work()` is the one question to ask before anything drops a project. `dirty` alone misses plug-in values.
