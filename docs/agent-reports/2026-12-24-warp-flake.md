# Rusty Agent Report: 24 December 2026 / Warp handover test that failed under load

> **Status:** Implemented.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/warp-flake`
> **Agent and date:** Claude Code, 24 December 2026 (UTC)

## 1. What I implemented

`rejected_swap_deferred_restart_primes_streamed_warp_at_one_saved_map_origin` failed on a busy computer. The test set-up was at fault. I found no product fault.

**Main cause.** `Studio::driver_config` asked for real-time priority in tests too. ALSA's null output never waits, as a sound card does, so its `SCHED_FIFO` callback thread held a processor at 95 to 97 %. Real-time throttling is off on this computer, so ordinary threads on that processor stood still for seconds: one interface frame took up to 8 s, and a finished preparation result arrived up to 12 s late. Meanwhile the transport ran on by up to 2 million frames, once so far that the output after the handover was silent.

**Second cause.** After the followed-map seek, the test did not wait for the engine to make it. The playhead rightly holds at the target (71975) until then. If the first interface frame saw that and then took over 2 s, the test gave up without looking again.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Test output | `crates/daw-ui/src/studio_audio_health.rs` | Test builds don't ask for real-time priority. The app still does. | Working |
| Test | `crates/daw-ui/src/studio_recorder_tests.rs` | Wait for the engine's seek revision, as the sibling test does. New test for the priority setting. | Working |

No assertion or time limit changed.

## 2. Current state and real screenshots

No visible change.

## 3. Verification

Load: the test pinned to two processors with 32 busy loops, no sound devices, its own X server.

| Check | Observed result |
| --- | --- |
| Stress, before | 11 of 20 runs passed |
| Stress, this change | 20 of 20 runs passed |
| `scripts/test-local.py -p daw-ui -- recorder_tests` | 181 passed, 0 failed, none needed a second run |
| Clippy for `daw-ui` with `-D warnings`, format, source layout | Passed |
| Full workspace tests, app launch, sound output | Not tested |

## 4. Known issues and limitations

- Its remaining 10 s limits are clock time, so a far heavier load could still reach them. With the fix the longest traced wait was about 2 s.
- The app would also give a null output real-time priority if a user chose one. I did not test that.

## 5. What remains: next priorities

None for this test.

## 6. Git state and deliverables

Branch `claude/warp-flake`, draft pull request. No new files besides this report.

## 7. Next-agent handoff

A test that opens an unpaced output must not give it real-time priority. If a test fails only under load, look for a `cpal_alsa_out` thread with class `FF` in `ps -eLo comm,cls,rtprio,pcpu`.
