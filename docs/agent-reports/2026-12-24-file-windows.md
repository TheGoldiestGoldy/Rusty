# Rusty agent report: 24 December 2026 / File windows beside the interface

> **Status:** Implemented and tested with stand-in windows.
> **Agent:** Claude Code (Opus 5.6). Follows the plug-in trust change.

## 1. What I implemented

Every file window ran `zenity` and waited for it on the interface thread. The window froze: no meters, no autosave, no recording display.

- `file_window.rs` runs one child process and reports its answer without waiting. Closing Rusty closes it.
- `studio_file_windows.rs` holds the one open window and what to do with its answer. While it is open, `raw_input_hook` holds new clicks, keys and dropped files, so nothing the answer depends on can change. Esc cancels it, and closing Rusty waits for it.
- All callers use it: open, save, save as, recovery, export, MIDI, sampler zones, impulse responses, missing media, library and plug-in folders.
- The "copy media" question of a first save uses the same path, so `save_project` no longer waits either.

## 2. Current state and real screenshots

No new controls. The real zenity windows were not opened by hand for this change.

## 3. Verification

New tests cover waiting, two windows at once, paths with spaces, cancel, failure, a replaced project, a cancelled save before New Project, held input, an answer while a control has focus, closing Rusty, and a first save. Full results are in the pull request.

## 4. Known issues and limitations

The file window is a separate window. It can fall behind Rusty's.

## 5. What remains

The owner should open, save and export once with the real windows.

## 6. Git state

Branch `claude/file-choosers`. The pull request records the tested head.

## 7. Next-agent handoff

Use `choose_path`, `choose_folder` or `open_file_window` for a new question. Never call `.output()` or `.wait()` on a process from interface code.
