# Rustie Agent Report: 2026-12-24 / background plug-in startup

> **Status:** Implemented. Tested with the test plug-in and a fake worker; not tried in the running app.
> **Workspace:** `Rusty-wt/plugin-start`, branch `claude/plugin-start`, from `4f1c431`, with `main` at `7907700` merged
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
| Rust tests | `python3 scripts/test-local.py -p daw-ui` on the final code | 1652 passed, 0 failed (16 of them for this module) |
| Clippy | `cargo clippy -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Release | only the probe test build | App release not built |
| Source layout, licences | `check-source-layout.py`, `check-license-compliance.py` | Passed |
| App launch/UI | none | Not tested |
| Audio output | none; tests hide sound devices | Not tested |
| Regression | new tests run with the gate switched off | 6 of 7 failed (play waited 1.0 s and 5.1 s); the blocked-plug-in test passes either way |
| Review findings | the new tests on the code of `940a792` plus merged `main` | 7 of the first 8 failed. The scene test was corrected, then failed with that fault put back. The panic test was written with the fix and was not seen failing |

The code was written before the tests; the tests were then shown to fail with the gate switched off.

## 4. Known issues and limitations

- The older tests show "playback follows" by the compile running with the started worker. The new ones play through a silent ALSA output. Nobody listened.
- A knob turned by hand while a recording or restart waits starts that plug-in again, with the new value. A value moved only by automation in that time can be lost when the worker is replaced.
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

The storage guard showed 67.13 of 70 GB after the last build. Check it before the next build.
