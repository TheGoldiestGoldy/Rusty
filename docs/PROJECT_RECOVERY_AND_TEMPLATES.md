# Project recovery, backups, templates and history

Launch 230. No `.rusty` schema change: everything below is files beside the project or small preference files.

## Behaviour
- **Closing** with unsaved work asks to save, discard or cancel. Rusty stays open during a take or an export, and when a save fails. The same question comes before New, Open and Recover replace the song. When the desktop ends Rusty without that question, it writes an autosave and leaves the session lock, so the next start offers the work.
- **When an autosave runs:** a minute after the last one if the song changed, also during a take, and at once after every take. A take is in no autosave before it ends. If Rusty is cut off in a take, the next start does not offer the recording yet; it stays in `~/Music/Rusty Recordings` as a file ending in `.wav.partial`.
- **Autosaves** of a saved project live in `~/.local/share/rustie/autosaves/<project>-<hash>/`. Unsaved work, read-only views and a project whose folder holds another session's lock use `~/.local/share/rustie/autosaves/session-<random id>/`, so no session rotates another one's files. Rusty never deletes a session folder that holds an autosave, unless you discard that work when closing. Rotation keeps the newest N (Settings > General) autosaves that load as projects. It never deletes the file just written, orders by the later of the file-name stamp and the modification time (so a clock that ran ahead cannot make a fresh file look old), and never deletes a damaged or foreign file.
- **Session lock** (`session.lock`, pid + `/proc` start time) marks a window that has not closed cleanly. At start-up a dead owner's session is offered: recover, recover and save as, open the saved file read-only, discard (forget the lock, keep the autosaves) or dismiss (offered again next launch). A live owner's lock is never changed. A window never overwrites or deletes a lock another process wrote.
- **Templates** are ordinary project folders in `~/Music/Rusty/User Library/Templates/<name>/` with copies of their media. File > new from template makes an unsaved project with its own media copies and fresh object ids. Settings > General chooses the default template (`~/.config/rustie/default-template`); a project given on the command line always wins.
- **Template media copies** live in `Templates/.instances/<name>-<pid>-<ns>/` while the new project is open. Every save of such a project collects its media into the project, so the saved file never points into `.instances`. The copies are removed when the project is replaced, on a clean exit, and by a start-up sweep of instances whose owning process is gone (real directories with the exact name only; links, other names and a running window's folder are untouched).
- **Crash recovery and `.instances`:** an autosave of an unsaved or edited template project names `.instances` media. The start-up sweep therefore skips any instance folder that the newest valid autosave of a pending recovery names; once that session is recovered, discarded or no longer pending, a later start sweeps it. A project recovered that way (or any project that references `.instances`) always collects media on save instead of asking. A replace while a collecting save runs defers the folder removal until the save finishes.
- **History** (View > history): labelled steps; clicking a step runs the same undo/redo steps as the keyboard.

## Known limits (coordinator decisions under delegation; Johnny may veto)
- Template names are ASCII slugs (letters, digits, `-`, `_`); other alphabets get a clear error for now.
- Saving a template copies its media synchronously on the UI thread (follow-up).
- Saving the first save of a template project collects media on the save thread, but the open project keeps pointing at the instance copies until it is replaced.
- Every autosave rotation fully parses each autosave (cost); a history jump is performed as repeated steps.
- Autosave folders of saved projects are keyed by the path as it was opened, so a symlinked path has a folder of its own. PID-namespace sandboxes cannot see each other's processes.
- A stale lock that is not recovered or discarded is offered again each launch.
- `Templates/.instances` is an internal folder.
