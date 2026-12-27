# Rusty Agent Report: 2026-12-27 / Queue 11 "Verify plug-in lifecycle under load", follow-up

> **Status:** Implemented. Listening, sound hardware and the owner's desktop checks are not tested.
> **Workspace:** branch `claude/lv2-thread-priority`, from `origin/main` at `639b690`, with `60648aa` merged in.
> **Agent and date:** Claude, 27 December 2026 UTC.

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| LV2 priority | `realtime.rs`, `studio_live_plugins.rs` | The LV2 worker is raised with the no-inherit flag, so a thread its plug-in starts later stays at normal priority | Working |
| Priority query | `realtime.rs` | A thread raised with that flag now reads as real-time. RTKit raises threads that way | Working |
| CI | `ci.yml`, `studio_plugin_lifecycle_tests.rs` | The test step grants the real-time permission the app uses, and fails if the priority tests would return early. Without it, two editor timing tests once replied in 19 ms on a runner, over the 10.7 ms limit; they had passed there before | Test only |
| Limitations | `KNOWN_LIMITATIONS.md` | The LSP VST3 bundle now loads. Rusty lists only the first of its 199 plug-ins | Docs |

## 2. Current state and real screenshots

No screen changed.

**The 19 December LV2 dropout, replayed.** The same song, with that day's script widened to a 2400-pixel window, one extra click, a later second reading and no factory-solo ending. It plays through the loop wrap, solos a track and reopens the Channel; it has no separate seek command. Saved buffer 128 frames, private display, null sink. The pre-fix build is `db73786`, the installed build `60648aa`. Both predate this branch: the replay measures the earlier Queue 11 fixes (#399, #401, #405), not the no-inherit flag. Five runs of each, alternating, 04:00 to 04:20. Numbers are dry fallback blocks on the LV2 card at the end of each run:

| Load | Pre-fix, per run | Installed, per run |
| --- | --- | --- |
| None | 1, 0, 1, 1, 1 | 0, 0, 0, 0, 0 |
| 4 CPUs, 4 workers at 55% | 1, 0, 3, 0, 0 | 0, 0, 0, 0, 0 |
| 32 busy processes on 16 CPU threads | 19, 34, 4, 11, 67 | 0, 0, 0, 0, 0 |

I read all 30 cards by eye. The CLAP card showed 7 in one heavy pre-fix run and 0 in every installed one.

**A vendor VST3 editor.** `lsp-plugins-vst3` 1.2.38 on the installed-plug-in test, hidden display: 20 openings and closings, a seek every 500 ms, ten saves, a kill and a restart. The stereo compressor had no dry block except after the kill, on shared memory (also under 32 busy processes) and on the pipe fallback.

The bundle's first plug-in, A/B Tester x2 Mono, is the one the app lists. Its window also opened and closed 20 times with no missed block, but its output was never the input nor sound on both channels, so the test's "audio differs" checks were switched off for that run. It is no use for judging sound.

Two of these runs, on the compressor, went to the real desktop by mistake: a variable left in my shell pointed the test at it. The plug-in's window opened and closed there about 40 times around 02:44.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| New flag assertion on the old code | `live_plugin_threads_have_real_time_priority_and_exports_do_not` | Failed as expected |
| Required checks | `cargo fmt --check`, `clippy -D warnings`, `scripts/test-local.py` with `RUSTY_REQUIRE_LV2_TEST=1`, `rt_no_alloc`, script tests, source layout, licences | See the pull request: run on the commit it names |
| Guard against returning early | Permission check forced to fail in a temporary edit, with and without `RUSTY_REQUIRE_RT_TEST`; logs kept | Failed with it, printed "skipped" and passed without it |
| Audio output | | Not tested |

## 4. Known issues and limitations

- The replay counts Rusty's fallback blocks. Nobody listened.
- Its LV2 plug-in is x42 Balance. No commercial plug-in was tested.
- Rusty lists one plug-in from a VST3 file that holds several. This belongs to plug-in discovery and was not changed.
- A thread a CLAP or VST3 plug-in starts from its audio thread inherits that thread's priority, as before.

## 5. What remains: next priorities

- P1, owner: listen to an LV2 effect on the real interface while the computer is busy.
- P1, owner: open, close and reopen a CLAP editor on the normal desktop during playback.
- P1, owner: the same with a VST3 editor. The LSP entry in the library (A/B Tester) can show that its window behaves, but not how playback sounds through it; that needs another VST3.

## 6. Git state and deliverables

- Branch `claude/lv2-thread-priority`. The pull request records the head, the checks and the review.
- Logs and screenshots stay on the owner's computer.
- I read the changes for private paths and secrets.

## 7. Next-agent handoff

The replay only discriminates with a control build: the old 25 December load showed nothing on either side. A shell that exports `RUSTY_EDITOR_TEST_USE_DISPLAY` sends editor tests to the real desktop; run them under `xvfb-run`.
