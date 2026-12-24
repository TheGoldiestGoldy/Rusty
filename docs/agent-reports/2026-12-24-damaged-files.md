# Rusty agent report: 24 December 2026 / Damaged files and crash log

> **Status:** Implemented and tested.
> **Agent:** Claude Code (Opus 5.6). Follows the file window change.

## 1. What I implemented

- `crates/daw-core/tests/hostile_files.rs` damages projects, MIDI, SFZ and presets in 1,500 seeded ways each. No loader may panic or stall.
- The first run found a data-loss defect. A number above the `f32` range, or a value that is not a number, was saved as `null`, and that file could not be opened again. `load_project_bytes` now refuses the number, and both writers, `ProjectSnapshot::to_json` (save and autosave) and `versioned_json` (templates), read the document back before anything replaces the file on disk.
- `crash_log.rs` adds every panic to `~/.cache/rusty/crash.log`, at most two files of about 256 KB. Only a failure on the main thread includes the list of calls, because naming calls is slow and audio threads must not wait for it.

## 2. Current state and real screenshots

No visible change except the two messages.

## 3. Verification

The new test failed on five of the first 230 changed projects before the fix. It passed 6,000 cases per loader after it. Results of the full suite are in the pull request.

## 4. Known issues and limitations

If a project holds a broken value, it cannot be saved until that value is changed. The message names the kind of value, not the track. Audio files, SF2 and plug-in state are not covered by the damage test.

## 5. What remains

Add audio files and SF2 to the damage test.

## 6. Git state

Branch `claude/hostile-files`. The pull request records the tested head.

## 7. Next-agent handoff

Run a longer search with `RUSTY_HOSTILE_CASES=100000 cargo test -p daw-core --test hostile_files --release`. Repeat one case with `RUSTY_HOSTILE_SEED=<seed>`.
