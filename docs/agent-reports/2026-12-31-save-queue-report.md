# Rusty Agent Report: 2026-12-31 / A save pressed while Rusty is still saving counts

> **Status:** Implemented and tested locally. Not reviewed, merged or installed.
> **Workspace:** `~/checkouts/b02-save`, branch `claude/b02-save-queue`, from `5ffe889` (item X1, not on `main` yet)
> **Agent and date:** Claude (omp), 31 December 2026

## 1. What I implemented

Paths are relative to `crates/daw-ui/src/`.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| Every save on one list | `studio_saving.rs` (new; the save commands moved here from `studio.rs`), `studio_persistence.rs`, `studio_recovery.rs`, `studio_project_file.rs` | A save starts when no other save, take or plug-in question is in its way, and takes the song as it is then. Several presses for one file are one save. | Working |
| Closing and new songs | `studio_close.rs`, `studio_boot.rs`, `studio_persistence.rs` | Closing, New Project and Open wait for, or refuse during, the saves on the list too. When the desktop ends Rusty, the saves on the list are made first. | Working |
| Removing plug-ins | `studio_plugin_removal.rs` | Its own "save afterwards" is gone. The list does that. | Working |
| Status line | `studio.rs`, `studio_saving.rs` | What a save does or waits for has its own place, beside other messages and errors. "saved" goes away with the next change. | Working |
| Keys | `studio_keys.rs`, `studio.rs` | S ignores key repeats. Repeats join a press only with the same modifiers. | Working |
| File windows | `studio_file_windows.rs`, `studio.rs` | A key that arrives in the same frame after the one that opened a file window is dropped, like every later one. | Working |
| Step volume | `studio_steps.rs` | Shift is read from each key press. | Working |

Decisions:

- **The song is copied when a save starts, not when it is asked for.** One copy then holds every press before it. Only a second file could make that wrong, so Save As asks for its file after the saves that were asked for before it have started. Nothing later can reach the first file.
- **A save waits for an audio take.** Rusty never saved during one, because the take is not a clip yet. The press used to be refused with an error and is now remembered. Notes and Session performances could be saved during the take: that still happens at once, and one more save follows when the take ends.
- **A failed save is tried once more only when save was pressed again during it.** Dropping that press would be the old defect. Without a new press nothing repeats.
- **After Save As, Ctrl+S means the new file,** also while it is being written and when the first try to write it failed.
- **Opening another song or a new one is still refused while a save runs or waits,** with the message it had. That message now ends with the save.
- **The two most likely causes of a failed save have plain words:** a full disk and a folder Rusty may not write to. Others keep the message they had.
- Skipped: a list the user can see or edit, a progress bar and retries on a timer. Nobody asked for them.

No existing assertion was changed. In `studio_computer_keyboard_tests.rs` the first S of one test is now also let go, because egui counts a second press without a release as a held key that repeats, and S ignores those. `audio_take` in `studio_drum_kits_tests.rs` is now visible to other tests.

## 2. Current state and screenshots

From the compiled app on a private X server with a private sound server and a throwaway home, build `ceab907`.

![The status line in eight situations: saving; one more save follows; a take runs; the save waits for the take; closing; Save As waits; the disk is full; the same during the next take](save-queue/status-lines.webp)

![The whole window while one more save waits](save-queue/one-more-save.webp)

Design rubric, status and transport (rows 1, 4, 5 and 12 not applicable): 2 live readout 2, 3 response 2, 6 navigation 2, 7 at rest 2, 8 no fuzz 2, 9 palette 2, 10 type and copy 2, 11 performance not measured.

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| New tests before the fix | the tests for the save during a save, the word "saved", the held S and the repeats, on the old code; the tests for the file window and the step volume with only that part of the fix taken out | All 6 failed as expected |
| Disk flush held for 15 s, takes recorded meanwhile (`takes`) | five takes; Ctrl+S, the SAVE button and File > save during the held save | Before (installed `956b1d7`): the file stayed at 2 takes for 40 s. Now: all 5 takes in the file 14.5 s after the first press, 2 saves in all |
| A take still runs when the held save ends (`intake`) | Ctrl+S during the take | No save during the take. It is in the file by itself when it ends |
| Closing during the wait (`close`) | close request with one more save waiting | Rusty closed by itself with all takes in the file and nothing to recover |
| Full disk (`full`) | every write to a temporary file refused with "no space left" | Old file whole, 2 tries for 2 presses, message stayed through the next take, one press saved all once there was room |
| New and open during the wait (`other`) | Ctrl+N, Ctrl+O | Refused, then both presses in the file and Ctrl+N worked |
| Save As during the wait (`saveas`, `saveasnow`) | with and without a Ctrl+S before it, then another take and Ctrl+S | Each file held exactly what belongs to it |
| Autosave during the wait (`autosave`) | flush held for 75 s | The autosave held all 4 takes while the file held 1. Then the file held 4 |
| Ctrl+S, Ctrl let go, S held for 1.2 s (`held_s.py`) | 5 times | Before: 5 clips cut. Now: none. A plain S still cuts |
| Ctrl+O and Delete while the window is paused (`open_then_key.py`) | 5 times | Before: 5 clips deleted. Now: none, and the file window opened each time |
| Ctrl+S while the window is paused (`shortcut_hitch.py`) | 20 times | 20 saved, none cut |
| Whole workspace | `python3 scripts/test-local.py`, run through the launch run's `fits.py` | 4055 passed, 0 failed. `discarded_prepared_work_keeps_admission_until_destruction_finishes` missed its time under load and passed alone |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Real-time audio | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 101 passed, 0 failed, 1 ignored |
| Format, layout, licences, scripts | the commands in `AGENTS.md` | Passed; 101 script tests |
| Listening, real sound card, a disk that is really slow | none | Not tested |

The scripts, logs and pictures are in `~/.local/state/rusty-launch-run/b02-20261231/`.

## 4. Known issues and limitations

- A signal that ends Rusty at once (SIGTERM) also ends a save that waits, as before. The file stays whole and the recorded WAV files stay in Rusty Recordings. Work of the last minute may be in no autosave.
- With a disk that never answers, the saves wait as long as the disk does. Closing a second time after 30 s closes Rusty, as before, and leaves an autosave.
- An older error that has nothing to do with saving still hides the word "saved", as before. What a save does or waits for shows beside it.
- Ctrl+Z held, and Ctrl let go first, still repeats as a plain Z and zooms. It changes nothing in the song. Seen, not changed.

## 5. What remains: next priorities

Nothing of this item. Actions that wait for a silent plug-in on the interface thread are item B01.

## 6. Git state and deliverables

- Branch `claude/b02-save-queue`. The app that was looked at is `ceab907`. The commit after it changes one test and adds this report.
- Committed: yes. Pushed: no. It comes after X1 is merged.
- New files: `studio_saving.rs`, `studio_saving_tests.rs`, this report and its two pictures.
- Secret and privacy checks: the pictures show no home folder, project or recording of the owner.

## 7. Next-agent handoff

Start every new kind of save with `save_project_to` or `save_project`, never with `start_save_with_media`: only the list knows what is in the way. To see a slow disk, write a number of milliseconds to `ctl/hold_fsync_ms` in the copied rig, or use `hold` in `studio_saving_tests.rs`.
