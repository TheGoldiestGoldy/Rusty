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

## Independent review follow-up (fresh read-only agent on head 427d108)
Fixed in the next commit, each with a test:
1. Template media no longer deleted under a saved project: instance folders are removed only while the project is unsaved; the first save of a template project always collects media (`wants_media_copy`).
2. `offset_object_ids` now covers compressor/plug-in sidechain sources (tracks and master) and MIDI transport track targets.
3./4. Lock ownership: a foreign lock (live or not-yet-recovered stale) is never overwritten or deleted by this window; only the exact offered stale lock is removed on Recover/Open, then this window claims the folder. Read-only open of a live session leaves its lock alone. No lock is written without `/proc` start time.
5. History jump no longer stalls when a gesture is pending (stops after two stalls in a row); a misleading comment corrected.
Not changed: in-memory media paths after a collected save (review item 7, left pointing at the kept instance folder, which is no longer deleted); rotation re-parse cost; note-label heuristics.
Re-run gates: fmt, clippy -D warnings, workspace tests (1280 passed, 39 ignored), rt_no_alloc, scripts, licence checks, diff check. This fix pass has not itself been re-reviewed.

## Second review follow-up (head b653332 reviewed: no blockers)
Fixed the reviewer's medium finding: every save of a template-born project that still references its instance folder now collects media (`wants_media_copy`), so a later plain Save can no longer write `.instances` paths into the `.rusty`. In-memory paths are deliberately not repointed (playback and undo keep working). New test `a_template_project_stays_self_contained_through_repeated_saves` performs two real saves and fails when the fix is removed. Re-run gates: fmt, clippy, workspace 1281 passed/0 failed/39 ignored, rt_no_alloc 57, scripts, licence, diff check. Still open: `.instances` folders are never swept; stale-lock offer repeats until recovered; this commit is not re-reviewed.

## Coordinator review round (REQUEST-CHANGES on b653332) — fixes
Merged origin/main 7f292b0 (library/menus redesign); template, recovery and history entries kept in the lowercase redesigned menu and windows use `eg_window`.
- Blocking 1: Settings no longer scans templates per frame (once per opening; `template_scans` counter test over 30 frames).
- Blocking 2: instance copies removed when the project is replaced and on clean exit (when unsaved, or when the saved file loads and never names the folder); start-up sweep of dead-pid instances with exact-name/real-dir/no-link rules. Deviation from the request: removal happens on replace/exit, not immediately after the save, because the open project still points at the copies and the saved file is already independent (test reads the saved file).
- Small: rotation protects the file just written and orders by max(name stamp, mtime) (skew test); Discard action added; non-ASCII template error; known limits documented in `docs/PROJECT_RECOVERY_AND_TEMPLATES.md`.
Tests: 21 backup tests; three mutations (no protection, per-frame scan, sweep ignoring liveness) each failed tests, then reverted.

## Delta review of 39dbe4e (APPROVE-WITH-NITS) — follow-ups
- N1: the boot sweep skips instance folders named by the newest valid autosave of a pending session; any project referencing `.instances` now always collects on save. Tests: keep needed folder / sweep unreferenced / recovered project loads media / saving collects; later sweep removes it once not pending.
- N2: replacing a project while a save runs defers the instance removal (`deferred_instance_cleanup`, flushed when the save ends and on exit). Test with a running save job.
- N3 (collect failing loudly on a missing source) not done: it belongs to the 220 collect code and is larger than a nit; unchanged.
- Mutation checks: sweep ignoring `keep`, and immediate delete during a save, each failed tests; reverted.
