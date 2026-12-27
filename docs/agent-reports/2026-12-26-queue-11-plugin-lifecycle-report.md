# Rusty agent report · Queue 11, plug-in lifecycle under load · 26 December 2026

> **Status:** Implemented. Listening, sound hardware, a real graphics driver and other plug-in makers are not tested.
> **Workspace:** branch `claude/q11-lifecycle`, from `origin/main` at `db73786`; the pipe fallback fixes are merged with `main` at `651561c`.
> **Agent:** Claude.

## 1. What I implemented

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| LV2 dry audio under load | `studio_live_plugins.rs` | A live bridge and its LV2 worker both ask for real-time priority. The bridge of an export doesn't. | Working |
| Errors in a plug-in's window code | `editor_window.rs`, `main.rs` | The worker reports an X11 error. Xlib's own handler ended the worker, and the sound with it. | Working |
| A CLAP plug-in closes its own window | `clap_host.rs` | `closed(true)` gets exactly one `gui.destroy`, also when Rusty closes the window at the same moment. | Working |
| CLAP dry audio under load on the pipe fallback | `clap_stream.rs` | The CLAP worker's audio thread asks for real-time priority on live pipes too, as on shared memory. An export's worker doesn't. | Working |
| Crash message | `studio_live_plugins.rs` | Rusty waits up to 50 ms for the exit status, so it can say how the worker ended. | Working |
| Test CLAP | `rusty-test-clap` | It can close its own window, make an X11 error, turn a mouse press into a gesture and save a state of any size. | Test only |
| Tests | `editor_window.rs` tests, `studio_plugin_lifecycle_tests.rs`, `ci.yml` | See section 3. | Test only |

The CLAP and X11 changes are in `crates/daw-plugin-host/src`, the others in `crates/daw-ui/src`.

### Why LV2 effects went dry

An LV2 effect uses the pipe bridge. Playback waits for the bridge thread and for the worker, and both had normal priority. Raising threads of the unchanged app from outside showed that both need it. 12 runs of each arm took turns with 8 busy processes at 55%:

| Raised | Dry blocks | Runs with dry blocks |
| --- | ---: | ---: |
| Neither | 87 | 4 |
| Bridge only | 102 | 4 |
| Worker only | 201 | 7 |
| Both | 3 | 2 |

## 2. Current state and real screenshots

No screen changed. Screenshots of the vendor's window stay out of the repository.

**LV2, the same probe on the old and new builds in turn.** Four CPUs, 16 runs of 400 blocks per cell:

| Load | Dry blocks before | After |
| --- | ---: | ---: |
| None | 5 | 0 |
| 8 processes at 55% | 10 | 0 |
| Mixed CPU, process and memory load | 22 | 0 |
| 16 processes at 100% | 168 | 0 |
| All, of 25,600 blocks | 205 | 0 |

**20 openings and closings of the editor during playback at the device's pace.** Half were closed by Rusty and half by the window's close button:

| Plug-in | Wet blocks | Dry blocks |
| --- | ---: | ---: |
| LSP Compressor, CLAP, shared memory | 3,455 | 0 |
| LSP Compressor, CLAP, pipe forced | 5,706 | 5 |
| Four other local CLAP effects | 9,042 | 0 |
| VST3 fixture, separate controller, both bridges | 1,612 | 0 |
| VST3 fixture, single component, both bridges | 1,613 | 0 |

Each of them, and x42 Balance (LV2, no editor), also played without a dry block through seeks every 500 ms and ten saves. After a kill the input came through dry, and the plug-in started again with its state.

**LSP editor, runs that finished 20 cycles:** 2 of 12 with the installed build, 12 of 12 with an error handler. The refused request comes from LSP's OpenGL code. I have seen it only with Mesa's software renderer.

## 3. Verification

Rows marked "earlier" or with no head were run before review, on an earlier commit. They were not re-run on this head.

| Check | Procedure | Result |
| --- | --- | --- |
| New tests on the old code | Self-close, crossed close, X11 error, priority and crash message | Failed as expected |
| Focused tests, before review | `scripts/test-local.py -p daw-plugin-host -p daw-ui`, filtered to editors and lifecycle | 49 passed (earlier head; superseded by the full run below) |
| Lifecycle fixture guard | The six lifecycle tests use `with_required_fixture`, which fails when the plug-in worker is missing instead of passing | Added after review |
| All checks in `AGENTS.md` | `cargo fmt --check`, `clippy -D warnings`, `rt_no_alloc`, `check-source-layout.py`, `check-license-compliance.py`, `unittest discover`, full `scripts/test-local.py` with `RUSTY_REQUIRE_LV2_TEST=1` | On commit `828a3c4` (the pipe fallback fixes merged with `main` at `651561c`): all passed, return code 0. test-local: 3423 passed, 0 failed, none retried. Its output does not show skips from passing tests |
| Editor timing under load | `editor_window` tests, 10 runs each | On `828a3c4`, 16 busy processes in a shell capped at 7 CPUs' time: 10 of 10 runs passed all 7 tests. Uncapped, 32 busy processes on 16 CPU threads: 10 of 10 with the new worker, 8 of 10 with the worker of `4a27415` (late replies of 13 and 20 ms) |
| VST3 fixture matrix | `vst3_editor_playback.py`, pipe and shared memory | Passed, 0 late blocks |
| Touch to arm | A press in the CLAP window and an edit from the VST3 editor each select the parameter, and "+ automation" adds its lane | Passed on both bridges |
| Largest state | Ten saves of the largest state a project may hold, then one byte more, on both bridges | Same bytes, larger one refused, audio stayed wet |
| 20 loads and unloads | Each worker continues from the state of the one before | Wet audio only |
| App on a private desktop | Openbox on a private X server, PulseAudio null output, 128-frame setting. Dismissed LSP's greeting, turned its Output knob, closed by EDIT and by the title bar, reopened three times | Passed. Same workers, both cards at 0 fallback blocks |
| Audio of that run | 24.5 s recorded from the null output | Level rose with the knob (+19.5 dB). No gap beyond the cue's own |
| Speakers, headphones, interface | | Not tested |

## 4. Known issues and limitations

- The X11 error test uses the test CLAP. VST3 workers install the same handler, but no VST3 test makes such an error.
- A plug-in that sets its own X11 error handler keeps it.
- A VST3 worker asks for real-time priority during an export too. This was so before this change and is left as it is. It goes against the rule that an export never competes with playback.
- The bridge allocates memory for saved states and parameter reports between audio blocks. Inside a test program with many busy threads, one such allocation waited 64 ms and the audio went dry. That did not happen in a process of its own. The lifecycle tests therefore wait for each reply, and late blocks are counted only at the device's pace.
- The installed LSP VST3 bundle still fails when Rusty reads its classes, so no vendor's VST3 editor was tested. No commercial plug-in was tested.
- A fifth local CLAP effect leaves the test tone unchanged, so the probe can't tell its wet audio from the input. It missed no block.
- Without permission for real-time priority, LV2 effects behave as before. The real-time test returns early, without failing, when the account may not use real-time priority. On a computer where Rusty gets real-time priority only through RTKit, the LV2 worker probably is not raised (`realtime.rs` falls back to `MakeThreadRealtime`, which may not accept another process's thread). Not tested.
- The LV2 half of the real-time test now fails in CI when its fixture can't be built (`RUSTY_REQUIRE_LV2_TEST`). The whole test still returns early where the account may not use real-time priority, which may be so on the CI machines. It ran in full on this computer.
- Two editor tests (20 cycles and the press test) return early, without failing, when no private X server is available. Their editor claims are untested in that case.
- With 16 busy processes in a shell capped at 7 CPUs' time, and every thread at normal priority, the editor timing tests failed in all of 5 runs. Raising only the worker's audio thread, 3 of 5 runs passed all 7 tests; the other two had one late reply and one failed X server connection. With the test thread raised as well, as the app's bridge is, 10 of 10 runs passed all 7. The cap itself stalls normal-priority threads, so these figures overstate what the same computer does uncapped (see section 3).
- The editor tests share one X server in CI. In one of five earlier loaded runs a connection to it failed. The load runs after the fix did not show this.
- Advisory, not fixed: `studio_live_plugins.rs` sets SCHED_FIFO on the LV2 worker's process. Threads the plug-in creates later from its main thread inherit that priority, because `realtime.rs` does not set `SCHED_RESET_ON_FORK`. A follow-up should add it when raising another process's thread.
- Exports that mix plug-in formats have their own gate and were left out.

## 5. What remains

- P1, owner: listen to an LV2 effect on the real interface while the computer is busy.
- P1, owner: open, close and reopen a CLAP editor on the normal desktop with the NVIDIA driver.
- P2: repeat the 20 cycles with a vendor's VST3 plug-in once one loads.

## 6. Git state and deliverables

- Private reviews by Opus 5.5 at high, in separate processes, approved `4a27415`. It became pull request #399, which the owner merged as `614fd4b`. The pipe fallback fixes came after it and go in a second pull request, reviewed separately; that pull request records the verdict and its head.
- `CHANGELOG.md`, `docs/AUDIO_ENGINE.md` and `docs/KNOWN_LIMITATIONS.md` are updated.
- Raw logs and recordings stay on the owner's computer.
- I read the changes for private paths and secrets.

## 7. Next-agent handoff

Read the comment above `request_realtime_for_tid` in `studio_live_plugins.rs` first. To measure an installed plug-in, run the ignored test `measure_a_lifecycle_at_the_devices_pace`. Its comment lists the variables.

On a private Xvfb the pointer can't pass x = 1279, whatever the screen size. Clicks further right are lost and look like dead buttons. Don't start a private Wayland session on a computer with RustDesk: its service moves to the new display.
