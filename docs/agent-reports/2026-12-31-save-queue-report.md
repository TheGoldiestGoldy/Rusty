# Rusty Agent Report: 2026-12-31 / A save pressed while Rusty is still saving counts

> **Status:** Implemented and tested locally. Reviewed once and returned (`8a52299`); this version answers that review. Not merged or installed.
> **Workspace:** `~/checkouts/b02-save`, branch `claude/b02-save-queue`, started from `5ffe889` (item X1), merged with `main` `77640e5`
> **Agent and date:** Claude (omp), 31 December 2026

## 1. What I implemented

Paths are relative to `crates/daw-ui/src/`.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| Every save on one list | `studio_saving.rs` (new; the save commands moved here from `studio.rs`), `studio_persistence.rs`, `studio_recovery.rs`, `studio_project_file.rs` | A save starts when no other save, take or plug-in question is in its way, and takes the song as it is then. Several presses for one file are one save. | Working |
| Closing and new songs | `studio_close.rs`, `studio_boot.rs`, `studio_persistence.rs` | Closing, New Project and Open wait for, or refuse during, the saves on the list too. When Rusty closes, its exit path makes the saves on the list first. A kill runs no exit path (section 4). | Working |
| Removing plug-ins | `studio_plugin_removal.rs` | Its own "save afterwards" is gone. The list does that. | Working |
| Status line | `studio.rs`, `studio_saving.rs` | What a save does or waits for has its own place, beside other messages and errors. "saved" goes away with the next change. | Working |
| Keys | `studio_keys.rs`, `studio.rs` | S ignores key repeats. Repeats join a press only with the same modifiers. | Working |
| File windows | `studio_file_windows.rs`, `studio.rs` | A key that arrives in the same frame after the one that opened a file window is dropped, like every later one. | Working |
| Save beside Record | `studio_recording.rs`, `studio_live_edit.rs`, `studio_saving.rs` | A save asked for before a take starts is made before or beside it. What a save says no longer cancels a waiting Record press, and a song that gets its file meanwhile is still the same song. | Working |
| Device boxes | `studio_device_strip.rs`, `studio_channel.rs`, `studio_devices.rs`, `studio_device_remove.rs` | A click on the name, the format or a control of a device highlights it, for every kind of device and on the master. | Working |
| Step volume | `studio_steps.rs` | Shift is read from each key press. | Working |

Decisions:

- **The song is copied when a save starts, not when it is asked for.** One copy then holds every press before it. Save As is the exception: when it is pressed while a save waits, that save gets the song as it is at that moment. What the user changes later belongs to the other file. If he then cancels Save As, a Ctrl+S that asked for more, during a take or after Save As, is still made.
- **A save pressed during an audio take waits for its end.** One that was asked for before the take, or about the take before it, does not: it is written before or beside the new take. Notes and Session performances are not clips yet while they run, so what is there is saved at once and one more save follows when the take ends.
- **A first save and Save As ask for a place, so during any take, or while a Record press waits, they wait for the end.** A file window takes all keys, also the one that stops the take. Before, it opened at once during MIDI takes and Session performances.
- **A failed save is tried once more only when save was pressed again during it.** Without a new press nothing repeats. Ctrl+S always means the file that failed, never the one before it. The message goes when another save starts or when any file holds the whole song.
- **After Save As, Ctrl+S means the new file,** while it is being written and after it failed.
- **New Project waits for an open Save As window,** because its question is about the song on screen.
- **A click on a control highlights the device from the press on,** because a knob is dragged. It does not move the live keyboard to that channel, and it leaves a range that contains the device as it is. The X is not part of the device. Playing a drum pad still keeps Delete away from the rack, as before.
- **Opening another song or a new one is still refused while a save runs or waits,** with the message it had. That message now ends with the save.
- **The two most likely causes of a failed save have plain words:** a full disk and a folder Rusty may not write to. Others, also a sound that can't be read, keep the message they had.
- Skipped: a list the user can see or edit, a progress bar and retries on a timer. Nobody asked for them.

No existing assertion was changed. In `studio_computer_keyboard_tests.rs` the first S of one test is now also let go, because egui counts a second press without a release as a held key that repeats, and S ignores those. `audio_take` in `studio_drum_kits_tests.rs` is now visible to other tests.

## 2. Current state and screenshots

From the compiled app on a private X server with a private sound server and a throwaway home. The first two pictures are from build `ceab907`, the other two from `35a5776`.

![The status line in eight situations: saving; one more save follows; a take runs; the save waits for the take; closing; Save As waits; the disk is full; the same during the next take](save-queue/status-lines.webp)

![The whole window while one more save waits](save-queue/one-more-save.webp)

![After the review: a failed save after a cancelled Save As; Ctrl+S after a failed Save As; a change made after pressing Save As; the same after cancelling it; a slow save, one that waits and a running take](save-queue/after-review.webp)

![An outside plug-in after a click on its name](save-queue/device-name.webp)

Design rubric, status and transport (rows 1, 4, 5 and 12 not applicable): 2 live readout 2, 3 response 2, 6 navigation 2, 7 at rest 2, 8 no fuzz 2, 9 palette 2, 10 type and copy 2, 11 performance not measured.

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| New tests before the fix | first version: the save during a save, the word "saved", the held S and the repeats, on the old code; the file window and the step volume with only that part of the fix taken out. After the review: one per finding and three for the device boxes, on the returned code. Save beside Record: with that part of the fix taken out | 6, then 12 failed as expected. Of the 5 tests for Save beside Record, 2 failed and 3 are guards |
| Tests without a failing run | the rest of the first version's tests for point 3: a take, a MIDI take, a failed save, Save As, the first save, opening and creating songs, the autosave, closing, the changed file; and the two about a second Save As and a forced close during one | They guard the simple orders. They were written with the fix |
| No file window over a MIDI take or a Session performance | `no_file_window_opens_over_a_midi_take`, `no_file_window_opens_over_a_session_performance`: a first save and Save As in each. Written after the second review, as guards | Both pass. Both failed with the check narrowed to audio takes, which was then put back |
| Disk flush held for 15 s, takes recorded meanwhile (`takes`) | five takes; Ctrl+S, the SAVE button and File > save during the held save | Before (installed `956b1d7`): the file stayed at 2 takes for 40 s. Now: all 5 takes in the file 14.5 s after the first press, 2 saves in all |
| A take still runs when the held save ends (`intake`) | Ctrl+S during the take | No save during the take. It is in the file by itself when it ends |
| Forced close around Save As (`forced-close/rig/fc.py`, 16 runs on build `35a5776` by the launch run's helper, logs in `forced-close/logs/`) | Ctrl+S and Save As during a take. Then a close request from the desktop with the Save As window on screen, during the take, and a second one 38 s later; or SIGTERM at several moments | Every close request was refused and Rusty stayed open. After Esc the song's own file held both clips and the change. SIGTERM ended Rusty at once: the file unchanged, the take's sound files whole, and nothing offered at the next start, unless a periodic autosave had run (after 75 s it was offered). With no Save As pending, the Ctrl+S pressed during the take was in the file 1.5 s after the take |
| Closing during the wait (`close`) | close request with one more save waiting | Rusty closed by itself with all takes in the file and nothing to recover |
| Full disk (`full`) | every write to a temporary file refused with "no space left" | Old file whole, 2 tries for 2 presses, message stayed through the next take, one press saved all once there was room |
| New and open during the wait (`other`) | Ctrl+N, Ctrl+O | Refused, then both presses in the file and Ctrl+N worked |
| Save As during the wait (`saveas`, `saveasnow`) | with and without a Ctrl+S before it, then another take and Ctrl+S | Each file held exactly what belongs to it |
| A failed Save As, then Ctrl+S (`failas`) | a folder without write permission, twice Ctrl+S, the second one with permission | The first file stayed byte for byte the same. The second Ctrl+S wrote the new file |
| A clip deleted after pressing Save As (`slowas`) | two slow saves; the file window came while the second one ran; then cancelled | The first file held the deleted take, and nothing later |
| Save As cancelled after a failed save (`cancelas`) | a full disk | Line and error stayed. With room, one press saved |
| Stop, Ctrl+S, Record in one go (`record`) | five times, and once beside a 6 s save | Every next take started by itself, and the finished take was in the file while it ran |
| A click on the name, the format and ON of an LSP compressor, then Delete (`plug/rig/click.py`) | one round each | Only the plug-in went. Before, in the launch run's rehearsal, Delete asked to remove the channel |
| Autosave during the wait (`autosave`) | flush held for 75 s | The autosave held all 4 takes while the file held 1. Then the file held 4 |
| Ctrl+S, Ctrl let go, S held for 1.2 s (`held_s.py`) | 5 times | Before: 5 clips cut. Now: none. A plain S still cuts |
| Ctrl+O and Delete while the window is paused (`open_then_key.py`) | 5 times | Before: 5 clips deleted. Now: none. The file window was seen 5 of 5 times on `ceab907`, and 4 of 5 on `35a5776` with other runs beside it |
| Ctrl+S while the window is paused (`shortcut_hitch.py`) | 20 times | 20 saved, none cut |
| Whole workspace, Clippy, `rt_no_alloc`, format, layout, licences, script tests | the commands in `AGENTS.md`, through the launch run's `fits.py` | They run on the commit that holds this report. The results are in the launch run's handoff `B02.md` and in the pull request |
| Listening, real sound card, a disk that is really slow | none | Not tested |

The scripts, logs and pictures are in `~/.local/state/rusty-launch-run/b02-20261231/`.

## 4. Known issues and limitations

- A kill (SIGTERM) ends Rusty at once and runs no exit path yet, and so does a logout or a shutdown that ends Rusty that way. Nothing is saved then, also no save that waits, as before. The file stays whole, the recorded WAV files stay in Rusty Recordings, and until the next periodic autosave the next start offers nothing. Launch item B16.
- With a disk that never answers, the saves wait as long as the disk does. Closing a second time after 30 s closes Rusty, as before, and leaves an autosave.
- A save during a long audio take waits for its end, and so does the autosave. That is launch item B12.
- When another save already waits, the Save As window opens once that save has started, not at the click. The status line says so.
- When Rusty closes while a plug-in hands over its settings, its exit path waits up to 3 s for them. A plug-in that does not answer keeps its earlier settings in the file.
- While the Save As window is open, a close request from the desktop is refused and Rusty stays open, also a second one 38 s later. After Esc, a Ctrl+S pressed during a take or after Save As is made into the song's own file. The exit path would make that save too if it ran with Save As still to ask (`finish_saves`, tested by `a_forced_close_makes_the_save_that_relied_on_save_as`), but in the app no close request reaches it while the window is open.
- Ctrl+S, then Save As while plug-ins still hand over their settings, then Save As cancelled: the first file is written without those settings, and no further save follows by itself. The status line says "your newest changes are not in the file yet. ctrl+s saves them." Launch item B14.
- New Project > save, then Save As, then cancel: the New Project is dropped without a message. Nothing is lost. Launch item B14.
- An older error that has nothing to do with saving still hides the word "saved", as before. What a save does or waits for shows beside it.
- Ctrl+Z held, and Ctrl let go first, still repeats as a plain Z and zooms. It changes nothing in the song. Seen, not changed.

## 5. What remains: next priorities

Nothing of this item. Actions that wait for a silent plug-in on the interface thread are item B01.

## 6. Git state and deliverables

- Branch `claude/b02-save-queue`. The cases that changed after the review, and the main ones again, ran on `35a5776`; the autosave, SIGTERM and paused-window cases on `ceab907`. The commits after `35a5776` change only this report, its pictures, two tests and one line of the changelog.
- Committed: yes. Pushed: no. It comes after X1 is merged.
- New files: `studio_saving.rs`, `studio_saving_tests.rs`, `studio_record_save_tests.rs`, this report and its four pictures.
- Secret and privacy checks: the pictures show no home folder, project or recording of the owner.

## 7. Next-agent handoff

Start every new kind of save with `save_project_to` or `save_project`, never with `start_save_with_media`: only the list knows what is in the way. To see a slow disk, write a number of milliseconds to `ctl/hold_fsync_ms` in the copied rig, or use `hold` in `studio_saving_tests.rs`.
