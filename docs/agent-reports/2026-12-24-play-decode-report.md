# Rustie Agent Report: 2026-12-24 / Audio decodes before Play, off the interface thread

> **Status:** Implemented. Findings from the review of fccd5bf are fixed; the new head is not yet rechecked.
> **Workspace:** `Rusty-wt/play-decode`
> **Agent and date:** Claude Code writer, 2026-12-24

## 1. What I implemented

Play, Record, Session takes and the monitor start now load audio that is not in the media cache on a background thread. They wait in the same place as for plug-ins, then run on the project as it is at that moment.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Background load | `crates/daw-ui/src/studio_play_decode.rs` | New worker and cache filling | Working |
| Waiting | `studio_plugin_start.rs` | The plug-in wait also waits for audio | Working |
| Compile | `studio.rs`, `studio_media.rs` | A file that just failed is not decoded again on the interface thread | Working |
| Tests | `studio_play_decode_tests.rs`, `studio_recorder_tests.rs` | 11 new tests. One old recorder test now loads its two clips first, as an opened project has them; its assertions are unchanged | Working |

## 2. Current state and real screenshots

No screenshot: the only visible change is the status line “loading audio…”. The running app was not opened.

Measured once, cold cache, release test build, 32 stereo files of 3 minutes (44.1 kHz into a 48 kHz project), generated in `/tmp`, sound devices hidden:

- The old blocking path: the Play call took 22.2 s.
- New: the Play call returned in 94 µs, playback started after 22.2 s, and the longest frame was 37 ms (the compile).

The temporary measurement test is not committed.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all` | Done |
| Rust tests | `python3 scripts/test-local.py -p daw-ui` | 1729 passed, 0 failed, after merging main |
| New tests without the change | load check forced to "ready" | 8 of the first 9 failed; the budget test passes both ways. The 2 tests added after review failed before their fixes |
| Clippy | `cargo clippy --locked -p daw-ui --all-targets -- -D warnings` | Passed |
| Layout | `python3 scripts/check-source-layout.py` | Passed |
| Release | full workspace gates | Not run (supervisor) |
| App launch/UI | | Not tested |
| Audio output | | Not tested |

After review: a frozen track's clips are no longer loaded; a take that waits again because the rate moved no longer says it did not start; the load worker sends its loader with the last file, so a frame cannot miss it (no separate test).

## 4. Known issues and limitations

These still run on the interface thread, as before:

- A start forced by external MIDI clock.
- Export, freeze, import and opening a project.
- Preparing streamed windows, and moving short files to disk when the project is over the media budget. That move decodes them again.

Also: one worker decodes file by file, so Play starts no sooner than before. A file removed by undo during the wait is still decoded before the worker goes on. Stop discards files not yet finished.

## 5. What remains: next priorities

P1: try it in the running app with a large project after a sample rate change. P2: decode several files side by side to shorten the wait.

## 6. Git state and deliverables

- Branch: `claude/play-decode`, from current `main`. HEAD: see the pull request.
- Committed and pushed: yes.
- New artifacts/screenshots: none.
- Secret/privacy checks: diff read; no private data or secrets.

## 7. Next-agent handoff

Read `studio_play_decode.rs` and the header of `studio_plugin_start.rs`. No collision known.
