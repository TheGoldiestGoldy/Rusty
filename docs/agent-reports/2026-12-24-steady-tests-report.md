# Rustie Agent Report: 2026-12-24 / steady tests

> **Status:** Implemented. Tests and test tools only; users notice nothing.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/steady-tests`
> **Agent and date:** Claude writer, 24 December 2026

## 1. What I implemented

Tests that failed on a busy computer now measure what they are about.

| Test | Cause | Change |
| --- | --- | --- |
| long preview prefix | 8 s wall-clock limit | checks how far the file was read (982,016 of about 28.8 MB; limit under 1,920,000) |
| modulation paint budget, 20,000-sound search | preempted time counted | thread processor time, same limits |
| chord catalog budgets | same | processor time from `/proc/thread-self/schedstat`, same limits |
| five dropped-file frames (400/500 ms) | same | thread processor time, same limits; the classifier stays blocked as before |
| two GATE knob tests and one TAP/pad test | TAP burst ends after 2 real seconds | taps are dated ahead; the test ends the burst |
| warped restart after a rejected swap | unpaced output ran past the 4 s clip (handover seen at 27 s), so silence was correct; the prep gate also opened itself after 5 s | 60 s clip, a check that names a runaway, gate limit 60 s |
| the same and three other output-capture tests | capture began before Play, so a pause filled it with silence | test-only `arm_next_restart_playing_capture` |
| `scripts/test-local.py` | `xvfb-run` cleanup failure counted as a test failure | the program's own exit code decides; no code noted is a failure |

`crates/daw-engine/src/driver.rs` changes only inside `#[cfg(feature = "test-gates")]`.
No product bug was found.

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

Other agents were building at the same time, so the load was not controlled. Run counts are small.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | `python3 scripts/test-local.py -p daw-ui -p daw-core` | 2027 passed, 0 failed, none rerun alone |
| Clippy | `cargo clippy -p daw-core -p daw-engine -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Script tests | `python3 -m unittest discover -s scripts/tests` | 49 passed; the 4 new ones failed before the fix |
| Layout, licence | the two `scripts/check-*.py` checks | Passed |
| Release, `rt_no_alloc`, full workspace | | Not run |
| App launch, audio output | | Not tested |

## 4. Known issues and limitations

- The warped restart test still depends on speed: its transport must stay inside 60 s, and it keeps its 5 s, 10 s and 300-500 ms limits. It was not run after the fix at more than 32 loops.
- Processor time does not see a thread that waits. It is used only where the code under test does not wait, or a blocked worker proves that separately.

## 5. What remains: next priorities

P1, shown to be fragile: `handover_stop_ack_preserves_exact_source_frame_continuity` fails 4/4 with a 200 ms sleep added before the Play command in `studio.rs`. Its 100,000-sample capture fills with old audio or silence before the restarted side arrives.

P2, other tight wall-clock limits, not changed and not seen failing:
- `studio_recorder_tests.rs`: about 140 asserts of 150, 300 or 500 ms around UI calls while a worker is held.
- `studio_factory_tests.rs`: cancel and teardown limits of 50 ms to 2 s.
- `studio_library_dnd_tests.rs`: pad worker teardown and blocked request, 250 ms.
- `daw-plugin-host/tests/editor_window.rs` 1-2 s; `studio_live_clap_tests.rs` and `studio_live_plugins.rs` 2 s; `live_plugin.rs` 1 s.
- `warp_16_voice_workload.rs` p99 against one block; `rt_no_alloc.rs` timing; `modulation_timeline_rt.rs` median of five.
- `studio_library_index_ui_tests.rs` and `hostile_files.rs`: 5-10 s.

## 6. Git state and deliverables

- Branch: `claude/steady-tests`, with `origin/main` 7907700 merged.
- Committed: Yes. Pushed: Yes, as one draft pull request.
- New files: `crates/daw-ui/src/studio_test_cpu.rs`, `scripts/tests/test_test_local.py`, this report.
- Secret/privacy checks: read through the diff; no secrets or personal data beyond the local worktree path.

## 7. Next-agent handoff

A 200 ms sleep before `seek_arrangement` in `start_playback`'s path is a quick way to find capture tests that depend on timing. Remove it afterwards. Do not wait with `pgrep -f <pattern>` inside `sh -c`: it matches itself.
