# Rustie Agent Report: 2026-12-24 / steady tests

> **Status:** Implemented, except that the warped-restart test still fails under heavy load (5 of 20). Follows pull request 293 and fixes the review findings on it. Tests and test tools only; users notice nothing.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/steady-tests`
> **Agent and date:** Claude writer, 24 December 2026

## 1. What I implemented

Tests that failed on a busy computer now measure what they are about.

| Test | Cause | Change |
| --- | --- | --- |
| long preview prefix | 8 s wall-clock limit | checks how far the file was read (982,016 of about 28.8 MB; limit under 1,920,000) |
| modulation paint budget, 20,000-sound search | preempted time counted | thread processor time, same limits |
| chord catalog budgets | same | processor time from `/proc/thread-self/schedstat`, same limits |
| five dropped-file frames (400/500 ms), and the 300/500 ms UI limits in the warped restart and handover tests | preempted time counted | `BlockingClock`: clock time less the run-queue delay (field 2 of `schedstat`), same limits, so sleeping and blocking still count; plain clock time where `schedstat` is missing |
| two GATE knob tests and one TAP/pad test | TAP burst ends after 2 real seconds | taps are dated ahead; the test ends the burst |
| warped restart after a rejected swap | unpaced output ran past the 4 s clip (handover seen at 27 s), so silence was correct; the prep gate also opened itself after 5 s | 60 s clip, a check that names a runaway, gate limit 60 s |
| the same and three other output-capture tests | capture began before Play, so a pause filled it with silence | test-only `arm_next_restart_playing_capture` |
| handover continuity, retried followed-map restart | the capture filled with idle silence or old audio before the restarted side arrived; the unpaced output then outran the streaming reader (holes) or ran past the clip (silence) | `arm_next_restart_handover_capture` leaves out idle silence, keeps the stop fade and holds the output to real time; 20 s clips |
| closing fade | 1 s wall-clock limit counted preempted time (1.05 s seen) | `BlockingClock`, same limit |
| `scripts/test-local.py` | `xvfb-run` cleanup failure counted as a test failure | the program's own exit code decides; no code noted, or success without a `test result:` line, is a failure |

`crates/daw-engine/src/driver.rs` changes only inside `#[cfg(feature = "test-gates")]`.
No product bug was found, but one is not ruled out: in an unexplained failure of the warped restart test the playhead stayed at 71975 while the engine advanced. Do not treat that test's failures as noise.

Pull request 296 reached main first and added a separate 5 s wall-clock limit to the five drop tests. The merge keeps the 400/500 ms limits on `BlockingClock` and removes the 5 s one: every wait that the 5 s limit counted is counted by the 400/500 ms limit, which is far tighter. The one difference is time spent queued for a processor, which is not the code's doing.

## 2. Current state and real screenshots

No UI change. Failures / runs, test and busy loops (`nice -n 5`) pinned to CPUs 0 and 1:

| Test | Loops | Before (4f1c431) | After |
| --- | --- | --- | --- |
| long preview | 40 before, 160 after | 2/2 | 0/1 |
| paint budget | 160 | 10/10 | 0/7 |
| sound search | 160 | 5/5 | 0/6 |
| released GATE knob | 160 | 2/5 | 0/2 |
| later GATE knob drag | 120 | 4/4 | 0/5 |
| dropped files batch | 120 | 9/9 | 0/7 |
| chord catalog | 40 | 6/6 | 0/3 |
| warped restart | 32 | 3/3 | 0/4 |

Command, per run, from the crate folder, with the environment `scripts/test-local.py` sets:

```bash
for i in $(seq $LOOPS); do taskset -c 0,1 nice -n 5 timeout 45 sh -c 'while :; do :; done' & done
taskset -c 0,1 bwrap --dev-bind / / --tmpfs /dev/snd --tmpfs /run/user/$(id -u) \
  xvfb-run -a <test program> --exact <test name> --nocapture
```

Other agents were building at the same time, so the load was not controlled. The "After" column is from the first version (786d4e6), with few runs. The 20-run counts below replace it.

### After review: 20 runs of each changed test

32 loops pinned to the same two CPUs as the test, stopped after every batch of about 40 s. Two such lanes ran side by side.

| Test | First repairs | Final |
| --- | --- | --- |
| five dropped-file frames | 0/20 each | 0/20 each, on the merged code |
| three `BlockingClock` tests | 0/20 each | 0/20 each |
| capture rate through finalization | 0/20 | 0/20 |
| handover continuity | 9/20 | 0/20 |
| closing fade | 9/20 | 0/20 |
| retried followed-map restart | 2/20 | 0/20 |
| warped restart after a rejected swap | stopped at 3 failures | 5/20 |

Also 0/20 each, unchanged since pull request 293: long preview, paint budget, sound search, chord catalog, both GATE knob tests, the TAP/pad test.

With a 200 ms sleep added before the Play command, the handover test failed 4/4 at 786d4e6 and passed 3/3 after; the other output-capture tests also passed 3/3 each with it. In one such run another worktree's test program held all 16 CPUs for about 85 minutes; the warped restart passed 3/3 through it.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | `python3 scripts/test-local.py -p daw-ui -p daw-core` at 786d4e6; after review the changed tests only | 2027 passed, 0 failed; then the table above |
| Clippy | `cargo clippy -p daw-ui --all-targets --locked -- -D warnings` after review | Passed |
| Script tests | `python3 -m unittest discover -s scripts/tests` | 50 passed; the new ones failed before their fixes; `test_test_local.py` passed 20 times |
| Layout, licence | the two `scripts/check-*.py` checks | Passed |
| Release, `rt_no_alloc`, full workspace | | Not run |
| App launch, audio output | | Not tested |

## 4. Known issues and limitations

- **The warped restart after a rejected swap is not fixed.** 5 of 20 loaded runs failed, mostly in the followed-map case, with two messages: "playback did not advance during live-refresh preparation" (playhead 71975, which is the followed cursor 72000 less the output delay, while the engine was at 331047 to 716839) and "rejected swap never scheduled fallback" (the status already read "saved 2 wav takes"). A third, "restarted driver output was silent", was seen once. The cause is not established. The 60 s clip from pull request 293 removed the runaway that was proven then, not these.
- The capture tests still run an unpaced output up to the restart, so they keep their deadlines.
- The handover test must stay inside its 20 s clip.
- After the review, storage was near its 70 GB limit, so only `daw-ui` and `daw-engine` were built; the chord test program was compiled with `rustc` into scratch space.
- Processor time does not see a thread that waits. It is used only where the code under test does not wait.

## 5. What remains: next priorities

P2, other tight wall-clock limits, not changed and not seen failing:
- `studio_recorder_tests.rs`: about 140 asserts of 150, 300 or 500 ms around UI calls while a worker is held.
- `studio_factory_tests.rs`: cancel and teardown limits of 50 ms to 2 s.
- `studio_library_dnd_tests.rs`: pad worker teardown and blocked request, 250 ms.
- `daw-plugin-host/tests/editor_window.rs` 1-2 s; `studio_live_clap_tests.rs` and `studio_live_plugins.rs` 2 s; `live_plugin.rs` 1 s.
- `warp_16_voice_workload.rs` p99 against one block; `rt_no_alloc.rs` timing; `modulation_timeline_rt.rs` median of five.
- `studio_library_index_ui_tests.rs` and `hostile_files.rs`: 5-10 s.

## 6. Git state and deliverables

- Branch: `claude/steady-tests-2`, with `origin/main` 6c1ceb9 merged.
- Committed: Yes. Pushed: Yes, as one draft pull request.
- Pull request 293 merged at 786d4e6, before these repairs; its review findings are addressed here. This pull request is not yet reviewed.
- New files: `crates/daw-ui/src/studio_test_cpu.rs`, `scripts/tests/test_test_local.py`, this report.
- Secret/privacy checks: read through the diff; no secrets or personal data beyond the local worktree path.

## 7. Next-agent handoff

Start with the warped restart: print the playhead, `cursor_before`, the seek revisions and the engine's timeline frame when it stops advancing. A 200 ms sleep before `seek_arrangement` in `start_playback`'s path is a quick way to find capture tests that depend on timing. Remove it afterwards. Do not wait with `pgrep -f <pattern>` inside `sh -c`: it matches itself.
