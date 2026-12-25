# Rustie Agent Report: 2026-12-25 / Unreliable tests on GitHub's runners

> **Status:** Implemented. One of the tests led to a real product bug, which is fixed too.
> **Workspace:** `~/Projects/Rusty-wt/flaky-three`
> **Agent and date:** Claude Code writer, 2026-12-25 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Editor window tests | `crates/daw-plugin-host/tests/editor_window.rs` | The self-close test has its own window title | Working |
| LV2 worker test | `crates/daw-plugin-host/tests/lv2_fixture.rs` | Blocks are sent at the pace of real audio, with a 10 s deadline; output before the response must be exactly 0 | Working |
| LV2 clip render (product bug) | `crates/daw-plugin-host/src/lv2_host.rs`, `lv2_render.rs` | The render waits for the plug-in's scheduled work before each block; new test `offline_render_applies_a_worker_response_on_the_next_block` | Working |
| Recorder test | `crates/daw-ui/src/studio_recorder_tests.rs` | Waits up to 5 s for the writers to stop, then checks three more polls | Working |
| Local test script | `scripts/test-local.py`, `scripts/tests/test_test_local.py` | `xvfb-run -d` instead of `-a` | Working |

Causes:

- **Editor, lines 382 and 321.** In CI the tests in this file run side by side on one X display. The self-close test and the twenty-times test used the same window title, so each could find the other's window after closing its own. Both failures have this cause.
- **LV2.** The plug-in's work runs on its own thread, which checks for work every 250 microseconds. The test sent 50 blocks back to back, so all could pass before that thread woke.
- **LV2 clip render.** It also sends blocks back to back, so the response landed at a different block each time, sometimes after the end of the file. Live playback doesn't wait and still must not; there the only addition is one atomic counter.
- **Recorder.** The teardown thread sets the stream's `dropped` flag before it sends its completion. The test allowed three polls, 2 ms apart.
- **Local script (this computer only).** Three `xvfb-run -a` started together all took display `:99`. The first program to finish stopped the server the others used, so no editor window opened. GitHub starts one server and isn't affected.

## 2. Current state and real screenshots

No visible interface change. No screenshots.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Editor, old test | All five tests on one display, 40 runs | 12 failed at line 382; the self-close test alone, 0 of 40 |
| Editor, line 321 | Twenty-times test while the self-close test repeats on the same display, 40 runs each, old and new alternating | Old 11 failed at line 321; new 0 failed |
| LV2 worker test | 20 runs with the 250 microsecond sleep stretched to 20 ms by a preloaded library | Old 20 failed; new 0 failed |
| LV2 clip render | New test, 40 plain runs and 20 with the stretched sleep | Before the fix 32 and 14 failed; after it 0 and 0 |
| Recorder | Temporary 200 ms delay between the stream drop and the completion message, since removed | Old test failed with the reported message; new test passed |
| Local script | Plug-in host suites side by side, as the script runs them | With `-a` 9 of 16 runs failed (old and new editor test); with `-d` 0 of 16 |
| Focused tests | `python3 scripts/test-local.py -p daw-plugin-host` | 85 passed, 0 failed, in four runs; before the script fix, two of those runs needed editor tests repeated alone |
| Focused tests | `python3 scripts/test-local.py -p daw-ui -- finalizer_` | 6 passed, 0 failed |
| Script tests | `python3 -m unittest discover -s scripts/tests` | 66 passed |
| Format, layout, licences | The three commands in `AGENTS.md` | Passed |
| Clippy | `-p daw-plugin-host -p daw-ui --all-targets -- -D warnings` | Passed |
| Full workspace suite, `rt_no_alloc` | Left to the supervisor | Not run |
| Audio output, app launch | None | Not tested |

## 4. Known issues and limitations

- The LV2 test failure did not appear from plain processor load (30 runs on two busy processors); it needed the stretched sleep. The recorder failure needed the added delay.
- Both editor tests also require each block reply within 10.7 ms. On this computer that limit was missed in some runs while a build used every core, with the old and the new tests. The limit is unchanged.
- A plug-in whose background work never ends now holds up a clip render. The app already stops a render after 180 s.

## 5. What remains: next priorities

P2: if the 10.7 ms limit fails on GitHub's runners, decide how to measure it there. Don't raise it without a reason.

## 6. Git state and deliverables

- Branch: `claude/flaky-three`, from `f085eb2`. The pull request shows the current commit.
- Committed: Yes. Pushed: Yes.
- Secret/privacy checks: read the diff; no private details.

## 7. Next-agent handoff

Give each editor test that opens a window its own title. Any LV2 test that waits for background work needs a deadline, not a number of blocks.
