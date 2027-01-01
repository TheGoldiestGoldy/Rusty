# Rusty Agent Report: 2027-01-01 / A long take does not hold back saving

> **Status:** Implemented, tested locally and seen in the compiled app. B12Review and B12Advisor asked for changes on `4f5eca3`. B12Review approved `e95dcea`; B12Advisor asked for one more change there, the session lock. It is in this head, with B13 merged in, and waits for the recheck. Not merged, not installed.
> **Workspace:** `~/checkouts/b12-take-save`, branch `claude/b12-save-during-takes`, base `main` `a9dabe08cde6` and `claude/b13-presets-at-play` `fb6617b6f707` (both merged in)
> **Agent and date:** Claude (omp), writer B12Writer, 1 January 2027. Board item B12.

## 1. What I implemented

Paths are relative to `crates/daw-ui/src/`.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| Ctrl+S during an audio take | `studio_saving.rs` | A take that runs holds no save back. The song file gets what is there at once, and one more save follows with the take, as MIDI takes did already. Only a stopped take that is just coming into the song (`recorder_is_finalizing`) still holds a save back, for the moment that takes. | Working |
| "collect all and save" during an audio take | `studio_saving.rs` | Writes the song at once without copying. The sounds are copied by the save after the take, so the disk stays free for the recording. | Working |
| A failed autosave | `studio_saving.rs`, `studio_persistence.rs` | It no longer cancels a Record press that waits. One can now follow every take, so this had become more likely. Its warning pushes no other message aside and stays until an autosave works or the song is in its file. | Working |
| Autosave | `studio_persistence.rs`, `studio_recovery.rs`, and one line in `studio_recording.rs` (three places), `studio_midi_recording.rs` and `studio_session_performance.rs` | Runs during takes. Every take that ends, with sound, notes or a Session performance, sets a flag, and the next autosave does not wait for the rest of its minute. The history looks at the song first, because a loop or slot take may not have reached it yet. | Working |
| The session lock | `studio_recovery.rs`, `studio_persistence.rs` | It is written only when the song's name, its file or the folder has changed, or the file is gone. Before, every save and autosave wrote it again and waited for the disk on the interface thread, now also during takes. | Working |
| Beside B13 | `studio_saving.rs`, test in `studio_plugin_ask_tests.rs` | Record asks plug-ins whose window is open. A Ctrl+S in the first moment of the take waits until such a question has ended, 20 ms or so, and is then made beside the take. The line says so. | Working |
| The buffer between the sound and the disk | `studio_recording.rs` | One constant, 10 seconds, for all three places. It was 3 seconds for inputs and 2 for another track's sound. It is made before the take starts, as before; the audio thread only fills it. | Working |
| Words | `studio_saving.rs`, `studio_persistence.rs`, `studio_recording.rs` | See below. "saved" is never said while a take runs, and after a take only when the song's file holds it. | Working |

The lines, in the order he can meet them:

| Moment | Line |
| --- | --- |
| The song is being written during the take | `saving Long.rusty… one more save follows when the take ends.` (as before) |
| Written, the take still runs | `Long.rusty has everything but this take. rusty saves when the take ends.` |
| He changes something after that | `your newest changes and this take are not in the file yet. rusty saves when the take ends.` |
| The file could not be written | the red message, and `Long.rusty could not be written. rusty tries again when the take ends.` |
| The same after "collect all and save" | `Long.rusty has everything but this take. rusty saves and copies the sounds when the take ends.` |
| A take has ended | `recorded 2 wav takes from 2 armed tracks • 0 dropped input frames`, before `saved 2 wav takes …` |
| A take was cut short | as before, with "kept" instead of "saved" |

Decisions, and why:

- **Nothing in the file points at a running take.** The take lives outside the song until it ends. The tests look for a name of a take file, a clip, a lane and a slot in the saved file, for every kind of take.
- **Warnings about a file that was written** (a media list from elsewhere, a sound that could not be read, a plug-in that did not answer) began with "project saved". During a take they begin with "project written".
- **The failure line avoids "is not saved"** during a take, so that the word does not appear at all.
- **Lines for a finished take that is not in the song** ("wav take saved at …", when a track is frozen or a clip limit is reached) stay. They name the place of a file to import and come with a red message that says so.
- **A song made from a template still copies its sounds during a take.** Its sounds lie in a folder that is removed later, so a file without the copies would be worse.

What the review found in `4f5eca3`:

1. Save As with copies fails, then Ctrl+S in a take works: the save after the take had forgotten the copies and said "saved". The save for after the take now gets the choice that was worked out for the failed place. Failing test first.
2. A failed autosave cancelled the next take. Failing test first.
3. Warnings after an interrupted slot, tapped or loop take said "saved". Changed. The new test failed first, but on a check of mine that was too strict, not on that word.
4. The line for "collect all and save" did not say that the sounds are still to come. Failing test first.

And in `e95dcea`:

5. The session lock, as above. Nobody reads its time to tell a living session from a dead one: that is decided by process number and start time. The time orders the sessions at the next start, and it is the age shown for a session without an autosave. Both now count from the first claim.
6. The warning of a failed autosave stood left of the red message and could push it out of the window. It stands last now.
7. The format check had refused `e95dcea`: I had formatted only some of the files.

## 2. Current state and screenshots

From the release build of `e2c1a5f` on a private X server and a private sound server, with a throwaway home, 1540x940.

![The status line during a take](save-during-takes/status-lines.webp)

From the top: 1.5 s after Ctrl+S in the take; after one more edit; after the second Ctrl+S.

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| New tests before the change | `fits.py test -p daw-ui -- …` on the first commit | 8 failed as intended, 3 passed: a guard for the save that waits for a take being kept, and two others the filter also matched (`red/step1.log`) |
| The stall tests and the words, before their change | the same, with the buffer still at 3 seconds | 4 failed as intended, and the one old test that is replaced (`red/step2-7.log`) |
| With every change | the saving, recovery and all recorder tests, before the review | 253 passed, 0 failed (`green/step2-7.log`) |
| The findings of the review, before their fix | `red/copies.log`, `red/review-1.log` | 4 failed, see above |
| With the fixes | the saving, recovery, autosave and take tests | 84 passed, 0 failed (`green/review-1b.log`). The run before it had 2 failures, both in checks of the new tests that were wrong, not in Rusty (`green/review-1.log`) |
| Every gate on the final head | format, layout, licences, scripts, workspace Clippy, `rt_no_alloc`, the whole test run | In the handoff `B12.md`, because this file is part of that head |

Kinds of take in the tests, with real writer threads and every frame compared: one track, two tracks, count-in, punch that ends by itself, loop passes, a Session slot, another track's sound (the last two by length, not by frame). Each one with a save in the middle, with an autosave right after it, and with a disk that stands still for 8 seconds.

In the app, two mono tracks at 48 kHz with a test signal in which every sample names its own position. "Before" is from B12Prep on `782ee54`:

| Case | Before | Now, build `e2c1a5f` |
| --- | --- | --- |
| (a) Ctrl+S 15 s into a 150 s take | Written 135 s after the press, at Stop | Written at once, with both edits and no part of the take. 0.1 s after Stop the file holds the take. 150.15 s, every sample right |
| (c) Autosave due during a 150 s take, kill -9 after it | No autosave in 150 s | Two in the take, the second with an edit made at 80 s, and a third with the take 0.1 s after Stop. The next start offers it: "2 tracks · 2 clips". Every sample right |
| (d) Ctrl+S 10 s into a take, kill -9 at 75 s | 0 of 3 edits in the file | 3 of 3. 75.04 s of sound on disk, 0.04 s missing |
| The writer threads held from outside, 3.5 s and then 8 s | 3.5 s ended the take | Both takes went on, every sample right |
| A 10-minute take: two saves in it, one edit that only an autosave held meanwhile, Stop, close, open | Not run | 600.17 s, every sample right, no gap. Everything is in the file |
| kill -9 in the middle of ten minutes: two edits before the save, one after it | Not run | Two edits in the file, the third in the autosave that the next start offers. 300.04 s of sound on disk, 0.04 s missing |

The runs of the final head are in the handoff.

**How long a save takes.** 20 saves in a row, ten of them in a take, each took 0.08 to 0.11 s from the press to the file, with a processor load of 17 to 29 from builds. Of ten saves in a take of 330 s, eight took 0.08 to 0.18 s, one 0.84 s and one 7.46 s. In the 10-minute take the second save took 6.6 s and the save after the take 16 s. For the 7.46 s the disk is the cause: the three flushes that this save waited for took 1.9, 2.9 and 2.5 s. A small program that only writes 1.2 KB and flushes it waited 6.7 and 4.3 s in the same seconds, and up to 10.4 s in that run (median 4 ms), while programs were being built on the same disk. For the 6.6 s and the 16 s the same is likely, but no flushes were measured there. The recording was whole in all of them (`logs/times-e2c1a5f-busy.txt`, `logs/timeslong-e2c1a5f.txt`, `logs/flush-beside-timeslong.txt`, `logs/long.txt`).

**Replaced test, by the advisor's decision:** `a_save_pressed_during_a_take_waits_for_it_and_holds_it` asserted that no save runs during a take. `a_save_pressed_during_a_take_is_made_beside_it_and_again_with_it` has the same beginning and asserts the new behaviour. No other existing test changed; `studio_record_save_tests.rs` is untouched.

Logs are in `~/.local/state/rusty-launch-run/b12-20270101/writer/`.

## 4. Known issues and limitations

- **After a crash in a take the sound is on disk, but Rusty does not offer it.** It lies in `~/Music/Rusty Recordings` as `.wav.partial`. Offering it at the next start, and a power cut, are item B21.
- **After a crash right after a save in a take, the next start says "can't recover · every autosave of this session is missing or damaged"**, although the song's file has everything but the take. The words are as before and wait for B21.
- **A first save, Save As, and a file that another program changed** still wait for the end of the take, because their window would take the key that stops it. The autosave protects the song meanwhile.
- **How long a save takes** depends on the song: every save reads all its sounds. During a take this happens beside the recording.
- **Plug-ins that do not answer** hold the window up during a save he presses, one after another, up to 1.2 s each, as at every save. Three of them can delay his Stop by about 3.6 s. The recording does not run there: it goes on and only gets longer. Accepted until B01. Read, not run.
- **The first session lock for a song or a folder** is still flushed to the disk on the interface thread, for example when he renames the song and saves during a take.
- **Copies can still be forgotten in one rare case:** Save As with copies failed, Ctrl+S in a take wrote the new file, and then the save with the copies fails too, on a full disk for example. Rusty says that it failed. The next Ctrl+S saves the song without the copies, as after any "collect all and save" that failed. Read, not run.
- **Stop while the disk stands still:** a loop take, a slot take and a take of another track's sound wait for the disk in the window, as before. Takes of ordinary inputs do not.
- **Five takes in a row** push older autosaves out, because Rusty keeps five by default.
- **Memory:** the longer buffer is up to about 3.8 MB for each open input at 48 kHz, 15 MB at 192 kHz.
- **Not tested:** a sound card, listening, a hard disk, USB or network disk, a power cut, eight or more tracks, native PipeWire.

## 5. What remains: next priorities

- B21: offer a cut-off take at the next start, and flush finished takes to the disk.
- B01: plug-ins, and the first session lock, on the interface thread, with the case "Ctrl+S in an audio take, then Stop, with one and with three plug-ins that never answer".
- Owner: record, press Ctrl+S in the middle, look at the line, stop.

## 6. Git state and deliverables

- Branch `claude/b12-save-during-takes`; head, tree and gates are in the handoff `B12.md` and in the pull request. Committed: yes.
- Changed: `studio_saving.rs`, `studio_persistence.rs`, `studio_recovery.rs`, `studio_recording.rs`, `studio_take_lanes.rs`, `studio_midi_recording.rs`, `studio_session_performance.rs`, `CHANGELOG.md`, `docs/PROJECT_RECOVERY_AND_TEMPLATES.md`. Tests: `studio_take_save_tests.rs` (new), `studio_saving_tests.rs`, `studio_recovery_tests.rs`, `studio_recorder_tests.rs` (one `mod` line).
- New picture: `docs/agent-reports/save-during-takes/status-lines.webp`.
- Private details: the pictures and this file were looked through. Nothing private.

## 7. Next-agent handoff

- The reviewer's question for the recheck: can a save in the first moment of a take wait longer than the question of B13 that it meets there?
- Rollback: revert the branch. No file format changed, and every file written during a take is an ordinary song file.
- For B21: `note_take_ended` in `studio_recovery.rs` is called at every place where a take leaves the recorder.
