# Rusty Agent Report: 2027-01-01 / Presets chosen in a plug-in's own window survive Play

> **Status:** Implemented, tested with the test plug-in, tried in the app with LSP's compressor as CLAP and VST3 on earlier builds of this branch. Reviewed twice and returned twice; this version answers both. The app matrix, the times and Play under disk load on the final code follow in the pull request text. Not merged or installed.
> **Workspace:** `~/checkouts/b13-presets`, branch `claude/b13-presets-at-play`, started from `a5d1891` (B10), merged with `main` `a9dabe0`
> **Agent and date:** Claude (omp), 1 January 2027

## 1. What I implemented

Play, Record, a Session take and the monitor replace every plug-in by a new one that starts from the song. What he had chosen in the plug-in's own window was only in the old one and was lost, unless he had pressed Ctrl+S. Play now asks the old ones while the new ones load.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| The question at Play | `daw-ui/src/studio_plugin_ask.rs` (new), `studio_plugin_start.rs` | Play, Record, a Session take and the monitor ask each plug-in that changed by itself or whose window was open since its state was last stored. No frame waits. An answer that differs goes into the song, and that plug-in starts once more from it. | Working; the monitor only with the test plug-in |
| Who has changed | `daw-engine/src/plugin_moves.rs` (new), `studio_plugin_hand_set.rs` | A value that moved without a touch, without Rusty's own knob and without automation counts as the plug-in's own change. LSP's CLAP tells a wheel turn, a double-click, a button or a menu only in this way while the song plays. | Working |
| Silent plug-ins | `studio_plugin_ask.rs` | Each has a question of its own. The start waits at most 33 ms for an answer beyond what loading takes, 100 ms for a plug-in that changed while Play waited. The rest is dropped and named in the status line. | Working |
| Song and sound the same | `studio_plugin_start.rs`, `studio_plugin_removal.rs` | A new plug-in that started from an older state is no longer counted as one started from the newer state when the plug-in may have changed by itself. Before, the song could hold the new preset while the old one played. | Working |
| Undo | `studio_plugin_hand_set.rs`, `studio_plugin_ask.rs` | A preset that Play takes over is one undo step. What was undone does not come back with Play. | Working, see section 4 |
| A start that waits for the disk | `studio_live_plugins.rs` | The temporary file with the state of a new plug-in is no longer synced to the disk. | Not yet proven under disk load |

Decisions:

- **An open window counts as a possible change.** A sample loaded in a sampler moves no value and some plug-ins do not say so. Asking costs one answer and, if the state is the same, nothing more: no undo step, no mark, no second start.
- **An answer never goes to a plug-in that has already started.** It is started again, or the song keeps what the started one has.
- **Nothing is waited for without a limit.** A plug-in that changes all the time is asked once at the press and once more.

No existing test was changed. One `mod` line was added at the end of `studio_plugin_start_tests.rs`.

## 2. Current state and screenshots

Nothing on the screen changed except one message: "lsp-plugins on FX answered too late. it plays its earlier settings. set it again in its window." The name is the plug-in's when Rusty has scanned it in this session, otherwise that of its file. Seen in the app in 2 of 2 tries with a plug-in that was stopped from outside.

Everything below was measured in the compiled app on a private display with a private sound server and a throwaway home, with LSP Compressor Stereo. **These are builds from before the two reviews, not the final code.**

| What | Build | Result |
| --- | --- | --- |
| Wheel, double-click, button, menu and preset; stopped and playing; CLAP and VST3; 2 tries each | `1b7de48` | The change was in the file in 40 of 40. It was heard after Play in 39. The other one had no sound for 8 s, see section 3. A button does not change the level, so for it only the file speaks |
| Four wheel notches while stopped, CLAP | `fb627e3` | The plug-in's readout after Play was the same as before in 12 of 12 |
| Four wheel notches while playing, Stop, Play, CLAP | `fb627e3` | The same in 12 of 12. With the old build `a5d1891` it was lost in 12 of 12 |
| Four wheel notches while stopped, VST3 | `fb627e3` | The same in 4 of 4 |
| A click and a whole drag of another knob within 0.2 s; a drag right after a wheel notch; Play | `fb627e3` | Both kept, 5 of 5 each. The old build kept them too, so the app did not show the loss that the review of B10 described. With the test plug-in a whole drag 110 ms after a click is lost without the question and kept with it |
| Window open, nothing changed, Play | `fb627e3` | The file is the same and closing asks nothing, CLAP and VST3 |
| Key to sound, CLAP, beside other builds | `fb627e3` and `a5d1891` | Median 88 and 80 ms, before 58 and 65 ms. The measurement was made for the notches, not for the time |

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| New tests before the change | `plugin_ask_tests` on the code without it | Failed as expected, among them the worst case: the song held 0.9 and the plug-in played 0.2. Five passed already: an answer after Play, undo while Play asks, redo with an open window, a plug-in that did not change, a Delete while Play asks |
| The two reviews | M1, M2, M3, F1, F2, F3 and the last corner of M2, each with a test on the code without the fix | Each test failed for the reason given in the review. For M2 the song held 6 and the plug-in played 5. A test with several cases stops at its first failure, so a card knob undone while playing (M1) and a broken audio file (F1) were not seen failing on their own |
| Every test | `fits.py test`, twice on `1b7de48` | 4,243 passed, 0 failed. `studio_recording::recorder_tests::discarded_prepared_work_keeps_admission_until_destruction_finishes` passed only when repeated alone, in both runs. It did the same in B10's runs. Nobody has looked for the cause |
| Format, Clippy, every test, `rt_no_alloc`, scripts, layout, licences, the VST3 check | the commands in `AGENTS.md`, through the launch run's `fits.py` | They run on the commit that holds this report. The results are in the launch run's handoff `B13.md` |
| Listening, a real sound card, a plug-in that is not from LSP, MON in the app, a Session take in the app | none | Not tested |

**A Play that stalled.** In the first matrix one Play had no sound for 8 s, and one needed 4.6 s. A later one of 4.5 s was caught in the act: both threads that start plug-ins waited for the disk to confirm the temporary state file. That was so before this change. It happens where the temporary folder is on a busy disk, as in the measurement; on the owner's computer that folder is in memory. The file is no longer synced. The text of commit `d270c8a` speaks of "up to ten seconds"; only the 4.5 s were traced to the sync.

**A wheel notch.** In the matrix one try kept 1.5 dB instead of 2. The display server handled four notches in all 52 tries that were counted. The plug-in's own window showed only three in 10 of them, also with the old build, and Play kept what the window showed. Why the plug-in drops one was not traced.

**Wrong first results.** One run that was meant to show F1 and F2 failing was worthless, because the fixes had already been compiled in. It is marked so in the logs, and the tests were run again without them. One song file seemed to lack a change; the save was still being written to the busy disk, and the script had read too early.

Scripts, logs and pictures: `~/.local/state/rusty-launch-run/b13-20270101/`, in `writer/` and `w/`.

## 4. Known issues and limitations

In the changelog, in plain words:

- A knob turned on Rusty's own card while stopped still wins over a preset chosen after it in the window.
- Play during a Delete that waits for a silent plug-in can lose a neighbour's preset. Rusty says so.
- The Start of an external clock waits for no answer. Rusty names the plug-in.
- Automation and an open window: each Play stores the last automated value and marks the song as changed, and that plug-in starts twice.
- A plug-in that moves its own knobs looks as if he had changed it.
- An edit while the song plays that makes Rusty start all plug-ins again does not ask them (`publication_plugins_ready`).
- Four or more big plug-ins changed at once load in two rounds, so Play takes longer.

Not in the changelog:

- Ctrl+S or a Delete on the same channel while the song plays still stores a preset that he has just undone. It was so before.
- A plug-in that keeps saying "changed" by itself can still bring an undone preset back with Play.
- Undoing an earlier edit can also forget a preset that is not stored yet.
- A change that the plug-in tells nobody of, made after an undo, is not asked for.
- A plug-in that changed and never answers is asked again at every edit while the song plays, and the window can stand still for 1.2 s each time.
- A second press of Play in the very frame in which all is ready takes no answer that came since the frame before.

## 5. What remains: next priorities

- P1, the second change of B13: the points of section 4, a VST3 test plug-in with presets as LSP does them, tests for the monitor and a Session take in the app, the plug-in's name in the question that Delete asks.
- For the owner: choose a preset in a plug-in's own window, press Play and listen. Then do it while the song plays, press Stop and Play. Then choose one and press Ctrl+Z while it plays, Stop, Play: the older sound must be back.

## 6. Git state and deliverables

- Branch `claude/b13-presets-at-play`. Committed: yes. Pushed: not when this was written.
- Changed: the files in section 1, `studio.rs`, `studio_plugin_params.rs`, `studio_plugin_manager.rs`, the test plug-in `rusty-test-clap`, two test files, `CHANGELOG.md`, `docs/AUDIO_ENGINE.md`, this report.
- The songs, home folders and the sound server were made for this. No user file was opened. The report holds no private details.

## 7. Next-agent handoff

Read `run/handoffs/B13.md` of the launch run, then the head of `studio_plugin_ask.rs`, which lists what holds. `w/rig/final.sh` runs the app cases and `w/gates.sh` every check.
