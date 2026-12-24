# Rustie Agent Report: 2026-12-24 / background plug-in startup

> **Status:** Implemented. Tested with the test plug-in and a fake worker; not tried in the running app.
> **Workspace:** `Rusty-wt/plugin-start`, branch `claude/plugin-start`, from `4f1c431`, with `main` at `b7ecd3c` merged
> **Agent and date:** Claude, 24 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Warm-up | `crates/daw-ui/src/studio_plugin_start.rs` | Before a realtime compile, missing workers start on background threads, at most 4 at once; the request runs again when all have answered | Working in tests |
| Callers | `studio.rs`, `studio_instruments.rs`, `studio_live_edit.rs`, `studio_recording.rs`, `studio_session_recording.rs`, `studio_rack_plugins.rs` | Play, monitor, live edit, publication, record and Session take wait; the compile takes the started workers | Working in tests |
| Unsafe notes | `studio_live_plugins.rs`, `scripts/check-source-layout.py` | `// SAFETY:` on the blocks that lacked one; the file's allowance is gone | Done |

A review of `940a792` found seven problems. All were real and are fixed:

| Finding | Fix |
| --- | --- |
| Publication never finished while automation moved a plug-in | Publication no longer waits as a request and never captures state |
| A Session take restarted workers endlessly | A request captures once; a later capture (Save, or the compile) does not count as an edit |
| A waiting Record became another recording after a view change | The view change calls it off and says so |
| A clock Start left the old request waiting and started a second worker; a clock Stop did not cancel | Start ends the request and waits for its workers; Stop cancels it |
| A resumed Play chose the first scene again | It resumes with the clips as they are |
| Publication could lose a waiting live edit | A waiting request goes first |
| A panic in a start lost a permit | A drop guard returns it |

A recheck of `63912ca` found three more. All were real and are fixed:

| Finding | Fix |
| --- | --- |
| A value set by hand while a request waited could be lost, and then overwritten in the project | Values set by hand are kept apart from automation already. The ones that changed since a worker began to start are sent to it before it plays. When a plug-in says its state changed, as after a preset loaded in its window, that state is captured and the plug-in starts again |
| A publication job that appeared while a live edit waited stopped the sound and reloaded every plug-in | Publication compiles the edit; the edit runs on its own only if no publication did |
| Each missing plug-in's saved state was copied and hashed on every frame | It is compared in place and copied only when a worker starts |

A third review, of `8f10bd2`, found two more. Both were real. Looking for the same kind of fault found four others:

| Finding | Fix |
| --- | --- |
| Save during a wait wrote a replaced or removed plug-in's class and state into the insert that took its place | A worker is found by track and insert uid, never by index, and only if it runs that bundle and class |
| A knob turned on a duplicated channel could reach the other channel, because both keep the same uid | Values set by hand, announced states and captures are kept by track and uid |
| Removing one of two copies of a plug-in left the other one playing the removed one's settings, because its worker was adopted by index | The adoption key also holds the insert's uid and role |
| Save during a waiting take brought back a plug-in value that had just been undone | During a wait, a worker no longer overwrites a saved state that undo or a preset replaced |
| Duplicating or copying a channel during a wait lost a value set by hand | The copy is made without touching the project, the waiting start, or the mark that a value moved |
| A failed plug-in's error could show on the insert that took its place | Errors are kept by track and uid |

`running_insert` in `studio_live_plugins.rs` is now the only way from the project to a running worker. One map by track and uid replaces the two older maps. Every caller, for an insert replaced, removed or reordered, a track deleted or duplicated, undo, and another project opened (which clears the map):

| Reader or writer | Before | Now |
| --- | --- | --- |
| `capture_running_plugin_states` (Save, export, freeze, edits), `capture_plugin_param_state` | Wrong after a chain edit or undo | `running_insert`, and the replaced-state rule |
| Duplicate and copy channel | Disturbed a waiting start | `track_with_running_states` |
| `plugin_control`: parameter card, plug-in window, presets, MIDI map, automation names, clip envelopes | Wrong after a chain edit | `running_insert` |
| `rack_plugin_control`: rack knobs | By uid; did not check bundle and class | `running_insert` |
| `poll_native_plugin_edits` | Wrong after a chain edit | Goes through the project's inserts |
| Wheel burst on a card | Kept an index for 180 ms | Keeps the uid |
| Values set by hand (`reconcile`), `announced`, `state_captured` | By uid alone | By track and uid |
| Automation picker (`studio_views.rs`), crashed label and RELOAD | Wrong after a chain edit | `running_insert` |
| Worker status and failure on a card | By track and index | `LivePluginRuntime::serves` |
| Compile: `register_live_insert`, rack build, adoption | Adoption by index, bundle and class | Uid added |
| `verify_live_adoptions` | Error kept by index | By uid |
| `capture_moved_plugin_states`, `report_plugin_worker_failures`, plug-in manager, closing windows on open | By the worker's own track or bundle | Right; unchanged |
| Offline export | Own workers from the same compile | Right; unchanged |

A fourth review, of `dae0af3`, found one data-loss fault: a value set by hand while no audio ran reached the next worker but never the project. Fixed in `studio_plugin_hand_set.rs`:

- Each running worker keeps the list of values set by hand that no saved state holds yet. A capture clears the list only when a stream runs and the audio thread has taken every value. Loading a preset on the card clears it, and so do undo and redo (see the fifth review).
- The next worker for the insert gets those values. This also holds after Stop, Play again, a cancelled wait, or a failed start. Once it has them, its state is captured into the project, which is marked as changed.
- Save during the wait does not wait. While a value is unsaved, the project stays marked as changed and the status line says so.
- A drag longer than the 256-place queue keeps its end: `set_param` remembers what did not fit, and it is sent once a stream runs.
- This also covers the same loss on `main` when playback is simply stopped.
- The master has no plug-ins. Channel, group and rack plug-ins use the same path.

A fifth review, of `040d4da`, found that those unsaved values beat undo and an older one could beat a newer preset. Both were real:

| Finding | Fix |
| --- | --- |
| After undo or redo, the next worker got a value set before it, which replaced the restored state and cleared redo | Each history step forgets unsaved values of the plug-ins, in chains and racks, whose saved data it changed. Other plug-ins keep theirs. Every restore, also a click in the history panel, goes through `history_step`; the batched step undo of PR 297 changes only how steps are recorded |
| While Play waited, a value from the plug-in's window came back over a preset loaded there after it | A capture that answers "my state changed" holds every value the plug-in had taken; only values still in the queue stay unsaved |

Found while testing redo: with playback stopped, a knob turned after an undo first stored the parked worker's older state over the undone one. A parked worker no longer overwrites a state that undo or a preset replaced.

A review bot committed `20c8e9a` to this branch: Stop or a project change now says why a waiting recording did not start. It is kept, with two repairs. Its test did not compile. Its change to the test helper `automated_frame` announced a state change on every frame, which a moved value does not do, and made an existing test fail, so the helper is as before.

Also fixed: a live edit used to replace a waiting Session take. Now it gives way, and still runs if the take is called off.

Two callers still start plug-ins on the interface thread on purpose: an external MIDI clock start (the clock cannot be kept waiting) and offline export (not changed). Saving automated plug-in state also still starts its offline worker in place.

## 2. Current state and real screenshots

No screenshots; the only visible change is the status text. Not seen in the running app.

Play cost measured with a temporary release probe (not committed), 32 audio tracks of 3 minutes each, stereo 48 kHz, three rounds:

| Step | Time |
| --- | --- |
| `decode_cached` for 32 files after `studio.media.clear()` | 12.4 s |
| `prepare_live_media` with media in memory | 0.2 to 49 ms |
| `compiled_graph` with media in memory | 0.3 to 0.6 ms |

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all` | Applied |
| Rust tests | `python3 scripts/test-local.py -p daw-ui` on the final code | 1707 passed, 0 failed (45 of them for this module) |
| Clippy | `cargo clippy -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Release | only the probe test build | App release not built |
| Source layout, licences | `check-source-layout.py`, `check-license-compliance.py` | Passed |
| App launch/UI | none | Not tested |
| Audio output | none; tests hide sound devices | Not tested |
| Regression | new tests run with the gate switched off | 6 of 7 failed (play waited 1.0 s and 5.1 s); the blocked-plug-in test passes either way |
| Review findings | the new tests on the code of `940a792` plus merged `main` | 7 of the first 8 failed. The scene test was corrected, then failed with that fault put back. The panic test was written with the fix and was not seen failing |
| Recheck findings | the new tests on the code of `63912ca` | The knob, window and preset tests for a recording, the window test for Play, and the publication test failed. The preset test for Play was added with the fix |
| Third review | the 6 new tests on the code of `8f10bd2` | All 6 failed for the expected reason: replace, remove, reorder and undo in the saved file or project; two copies of a channel; duplicate during a wait. The error-label and wheel-burst fixes have no test of their own |
| Fourth review | the 11 new tests on the code of `dae0af3` plus `main` at `6c1ceb9` | All 11 failed: Stop and Play again (channel, group, rack), Save during the wait (channel, rack), undo then a knob in a waiting take (2), Stop during the wait, a failed start, a knob while stopped, a long drag. The two rack tests first failed in their set-up; with that corrected, they failed for the expected reason |
| Fifth review | the new undo, redo and preset tests on the code of `040d4da` | Undo, undo of only the last-touched mark, redo, and the preset during a Play wait failed. The test that an unrelated undo keeps the value passes before and after. The history-jump test was added with the fix and was not seen failing |
| Hung run | one full run stopped after 11 minutes | The recorder test `finalizer_spawn_failure_retires_delayed_backend_callback_off_ui` waited for its own writer while unwinding, most likely after one of its 150 ms limits failed under load. That test and the code it runs are not changed here. The two full runs after it finished |
| Test load | this module's tests run side by side | 9 of 28 failed on the starved computer and passed alone. Without a sound card, a silent stream runs flat out at realtime priority. The tests now take turns; then 28 passed together |

The code was written before the tests; the tests were then shown to fail with the gate switched off.

## 4. Known issues and limitations

- The older tests show "playback follows" by the compile running with the started worker. The new ones play through a silent ALSA output. Nobody listened.
- Undoing a plug-in value during Arrangement playback still keeps the running worker with the newer value, as on `main`, and a Save after that stores it. Read in the code, not tested. The new rule covers only the time of a wait.
- While a plug-in's replacement starts, the new insert's card has no parameters and the old plug-in is still heard.
- The preset name on a plug-in card is still kept by index, as before, so it can show on the wrong plug-in after a chain edit.
- A value set by hand while a request waits is kept. A value moved only by automation in that time can be lost when the worker is replaced.
- "My state changed" counts once per plug-in and wait, because some plug-ins say it for automation too. A second preset loaded in the plug-in's window while that plug-in starts again is lost. A plug-in that says it for automation can start once more.
- A window change that the plug-in reports neither as a touched parameter nor as a changed state is not noticed.
- While publication prepares a full restart, a preset loaded in a plug-in's window is not captured, as before.
- A value still unsaved is in neither an autosave nor an export, and a channel copied or duplicated then gets the older value; the original keeps its own.
- A knob set on the card while no audio runs, before a preset is loaded in the plug-in's own window, still goes to the next worker after that preset, because the plug-in never had it.
- After an undo with playback stopped, the card still shows the parked worker's values. Setting a knob to exactly the value shown is then not noticed.
- With a plug-in that never starts again, the project stays marked as changed after every Save, because the value is not in the file.
- In a session with automation, the capture after a start also starts the offline worker in place, as letting go of a knob does.
- The queue change is in `daw-engine` (interface side only). It is tested through `daw-ui`; the `daw-engine` tests were not run.
- A knob moved less than one audio block before Record is pressed may miss that capture. Not seen, not tested.
- A clock Start still holds the window until the plug-ins answer. A recording that waited then is not started, and a message says so.
- If the sample rate changes while Play waits, the compile starts the plug-ins itself, as before.
- A restart that needs new workers during playback stops the sound, then waits. Before, it stopped the sound and froze. The transport shows stopped meanwhile; Space asks to play again, Stop cancels.
- With Session view or a monitor graph, the first audition note can be silent while workers start.
- A cancelled worker that is still loading ends at its own 2.5 s handshake limit, not at once.
- A failure from a start that was cancelled is not added to the plug-in's crash count.
- The list of workers to start repeats the compile's track and rack rules. If they drift apart, the compile starts the missed worker in place, as before. One test covers audio, group, rack and a Session MIDI track.
- Asking running workers for moved parameters still happens on the interface thread (up to 1.2 s per insert), as before.

## 5. What remains: next priorities

- P1: decode on a worker when play finds media missing from memory (for example after a sample-rate change). Smallest fix: in `start_playback_inner`, if a referenced path is not in `self.media`, prepare it with the existing publication worker (`live_media_snapshot` and `prepare_live_media_work`) and run the request again, as this change does for plug-ins.
- P2: try it in the running app with a slow real plug-in, including record with count-in.

## 6. Git state and deliverables

- Branch and HEAD: `claude/plugin-start`; see the pull request for the head.
- Committed: Yes. Pushed: Yes.
- New artifacts/screenshots: none.
- Secret/privacy checks: diff read; no personal data or secrets.

## 7. Next-agent handoff

The storage guard showed 54.09 of 70 GB after the last build. Check it before the next build.
