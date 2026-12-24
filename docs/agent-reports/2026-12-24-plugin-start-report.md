# Rustie Agent Report: 2026-12-24 / background plug-in startup

> **Status:** Implemented. Tested with the test plug-in and a fake worker; not tried in the running app.
> **Workspace:** `Rusty-wt/plugin-start`, branch `claude/plugin-start`, from `4f1c431`
> **Agent and date:** Claude, 24 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Warm-up | `crates/daw-ui/src/studio_plugin_start.rs` | Before a realtime compile, missing workers start on background threads, at most 4 at once; the request runs again when all have answered | Working in tests |
| Callers | `studio.rs`, `studio_instruments.rs`, `studio_live_edit.rs`, `studio_recording.rs`, `studio_session_recording.rs`, `studio_rack_plugins.rs` | Play, monitor, live edit, publication, record and Session take wait; the compile takes the started workers | Working in tests for play, monitor and record; live edit, publication and Session take not tested |
| Unsafe notes | `studio_live_plugins.rs` | `// SAFETY:` on the blocks that lacked one | Done |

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
| Rust tests | `python3 scripts/test-local.py -p daw-ui` (before a one-line Clippy edit), then `-- plugin` on the final code | 1640 passed, 0 failed; 72 passed, 0 failed |
| Clippy | `cargo clippy -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Release | only the probe test build | App release not built |
| Source layout, licences | `check-source-layout.py`, `check-license-compliance.py` | Passed |
| App launch/UI | none | Not tested |
| Audio output | none; tests hide sound devices | Not tested |
| Regression | new tests run with the gate switched off | 6 of 7 failed (play waited 1.0 s and 5.1 s); the blocked-plug-in test passes either way |

The code was written before the tests; the tests were then shown to fail with the gate switched off.

## 4. Known issues and limitations

- With no sound device in the tests, "playback follows" is shown by the compile running with the started worker, not by sound.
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

The storage guard showed 69.37 of 70 GB after these builds. Check it before the next build.
