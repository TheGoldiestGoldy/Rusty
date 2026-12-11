# Launch 230 — backup recovery, templates and history

Branch `launch/230-backup-recovery`, base `origin/main` e445ef7 (merged, not rebased).

## Provenance
The branch began with ~1,587 uncommitted lines from an OpenCode agent that died. They were preserved as checkpoint commit 37b0ed0. That tree did **not compile** (missing `serde` in daw-ui, missing `default_template` setting, unwired startup/exit hooks). This pass fixed those and added tests; the inherited design is otherwise kept.

## What is implemented (IMPLEMENTED + TESTED, local only)
- **Rotation** (`studio_persistence.rs`): keeps the newest N autosaves that load as projects; damaged or foreign files never count and are never deleted.
- **Recover-newer selection**: `newest_valid_autosave` skips damaged files; Recover window shows previews (name/tracks/clips) and a NEWER THAN SAVED tag (`autosave_is_newer_than_saved`).
- **Session lock** (`session.lock` in the autosave folder: pid + `/proc` start time, so a recycled PID counts as dead). Written on project install, save, autosave and recovery; released on clean exit (`studio_boot.rs` `on_exit`). Startup scan offers Recover / Recover and Save As / Open saved read-only / Dismiss; a live owner is never recoverable and its lock is never removed.
- **Templates**: File → Save as Template / New from Template; ordinary project folders under `~/Music/Rusty/User Library/Templates`, with media copies. Same name is refused, never overwritten; a failed save removes only its own half-made folder. A new project from a template gets its own media copies (`.instances`) and offset object ids (`Project::offset_object_ids`).
- **Default template**: Settings > GENERAL row; stored in the plain preference file `~/.config/rustie/default-template`. Opens only when no project was given on the command line.
- **Labelled history**: `ProjectSnapshot::change_label`; View → History lists labelled steps and jumps with the same undo/redo steps.
- No `.rusty` schema change (stays 11 / unchanged). No new dependency (lock serialised via `serde_json::json!` to avoid adding `serde` to daw-ui).

## Tests (`studio_backup_tests.rs`, 11 new + `offset_object_ids` core test + 2 existing rotation tests moved to real project bytes)
Interrupted save (stale tmp + truncated newest autosave + intact saved file), failed atomic save, stale vs live vs recycled-PID lock, own-lock lifecycle, crash-then-restart recovery, rotation incl. damaged files, newer-than-saved, template round trip (media, ids, group references, template bytes untouched, duplicate refused, missing media refused), default template, history jump == stepwise undo/redo.

**Red-first caveat:** the implementation pre-existed, so the new tests passed on first run. Two mutations (lock always live; rotation deleting damaged files) made 3 of them fail, then were reverted.

## Verification (exact tree: this branch head after merge of e445ef7)
fmt, clippy `-D warnings`, `xvfb-run test --workspace --locked` (daw-ui 534 passed/32 ignored; daw-core 200 + 20; all ok), `rt_no_alloc` release, scripts unittest (25), license check, third-party notices check, `git diff --check`: all passed. Storage 27.7 GB / 60 GB.

## Not done / limitations
- No GUI click-through, no real `kill -9` run; crash is simulated with disposable profiles. OWNER-ACCEPTED: none. Not REVIEWED, not MERGED, not INSTALLED.
- Lock is per project-name autosave folder: two live windows with the same project name share one lock file.
- Existing rotation tests changed fixture bytes from `{}` to real project JSON because rotation now only deletes complete projects.
- Undo labels are derived by snapshot diff, so unusual edits fall back to "Edit project"/"Edit track".
- Template "New" does not yet offer rename/delete/set-default from the dialog (default is set in Settings).
- One flaky observation: `lv2_file_state_reopens_cold_and_export_matches_playback` failed once in an isolated `-p daw-ui` run (plug-in worker not built), and passed in the full workspace run; not touched.
