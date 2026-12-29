# Rusty Agent Report: 2026-12-28 / Audio engine process

> **Status:** Implemented. See [#433](https://github.com/TheGoldiestGoldy/Rusty/pull/433) for the review and checks on the latest revision. No physical device or listening acceptance.
> **Workspace:** `engine-process` checkout, branch `claude/engine-process`.
> **Agent and date:** Claude and Codex, 2026-12-28 to 2026-12-29 UTC.

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Process and memory | `crates/daw-engine/src/process/`, `driver_process.rs` | `main` forks a helper before it starts a thread. A child of the helper owns the device streams, the audio callback and the render workers. Graphs and queues lie in one shared mapping and are handed over by pointer, so the DSP code did not change | Working |
| Recording | `crates/daw-ui/src/studio_capture_process.rs`, `studio_recording.rs` | The recording callback writes into shared queues. The app keeps the take writer and the project | Working |
| Recovery | `studio_audio_health.rs`, `studio_output.rs`, `studio_plugin_hand_set.rs` | When the engine ends, the app stores the state of the plug-ins, reports the loss, stops, completes the take and waits for Play. It also waits after any failed start, and asks for a restart of Rusty when the helper is gone. After four engines in a minute it refuses to play for a while | Working |
| Real-time limits | `process/limits.rs`, `realtime.rs` | Only the engine process accepts RealtimeKit's CPU-time limit. On the kernel's first warning it gives up real-time priority for a second. It asks again for refused threads for half a minute | Working |
| Several cores | `parallel.rs`, `engine.rs` | An ordinary account now plays on up to four cores. On every account, render workers sleep as soon as the rest of a block has no work for them | Working |
| Check for shared memory | `process/audit.rs`, `engine/rehearsal.rs`, CI | Tests play the next blocks first in a copy that has only what an engine process has. Compiled only with `test-gates` | Working |

That check and the reviews found these mistakes, all fixed:

- The callback read things that only the app had: the arrangement sequencer, resident audio, the scene clock, long Session clips and their meters, sampled (SFZ) instruments, and the list of plug-in values set by hand. Each could have ended the engine during normal use.
- JACK connections were looked up under the wrong process and counted as disconnected.
- The kernel raises its warning after each overload, so a second overload would have ended the engine without one.
- After a loss, a take from another track could freeze the window, and plug-ins and stretched clips of the old engine kept running.
- After a loss, a failed start could make Rusty try again by itself until its starts were used up.
- A preset loaded in a plug-in's window was lost with the engine. `main` loses it too, when audio restarts or a device disappears.
- After about three restarts of the audio in 20 seconds, RealtimeKit refused the callback, and nothing asked again.
- Refused render workers used to exit at startup. They now sleep in the engine until granted priority. After an overload they stop taking work until their priority comes back. Retrying the callback comes first.
- Render workers waited in a loop for work that never came. That is so on `main` too.
- **Play could do nothing while Rusty showed a playing song.** A restart sends the engine a new graph and then Play, in two queues. When both arrived between its look at one and at the other, the old graph used up the Play, and the new graph stood still. Session launches, mixer changes and the start of a recording had the same gap. What is sent for a graph now waits for it. That is so on `main` too. The plug-in tests showed it on GitHub's computers and here: with the check on and without real-time priority, 14 of 520 rounds failed before, 0 of 540 after.
- The playhead could stand still while the song played: after an edit right after Play, before the first callback, and after a seek while a second edit still waited for the crossfade of the first. Of a seek and a new graph, the engine can take the older one last, and that took the revision back that the app waits for. That is so on `main` too. GitHub's slower computers showed the first case, the reviewer found the second.

## 2. Current state and real screenshots

The window looks as before. When the engine ends, the message says so, and nothing starts it again until the user asks for sound. In this picture a plug-in was playing when its engine was killed. The project is marked as changed because the plug-in's sound was stored at that moment.

![The running app after its engine was killed](engine-process/after-a-loss.png)

Seen in the running app on an ordinary account (`prlimit --rtprio=0:0`), with a private display and sound server:

- The callback and three render workers ran with real-time priority in the engine process, with a time limit of 100,000/200,000 µs. The editor had no such limit and no audio callback or render worker. Live plug-in bridge threads run in the editor and can have real-time priority when permitted.
- After `kill -9` on the engine, the app stays, the sound stops, and no engine starts by itself. Play starts the next one, and the song is as loud as before (-31.7 dB).
- Nothing outlives the app.

## 3. Verification

The table records the checks at `9f9d815` unless noted. Tests ran through `scripts/test-local.py` or the same isolation. Later changes fixed the playhead, the shared-memory check and worker recovery. After merging `main` at `1d378ff`, the app passed twice normally (2,242 tests) and twice under the memory check (2,176 tests). [Twenty more hosted runs](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/52519090118) passed before the worker recovery change. The pull request records checks on the final revision.

`refused_render_workers_join_without_reopening_audio` disables direct priority in the test engine and points it at an absent bus. On a machine with direct permission it restores that permission, revokes one worker's priority without a warning, then sends the engine an overload warning. Both workers must return after each interruption. Across those changes the audio must match a single-core render bit for bit. `--one slow_priority_replies` uses a private bus to hold replies across a stream query and close. The engine's standalone tests also run without `test-gates`; only the memory rehearsal needs that feature.

Review also found a race when a Session launch or mix change arrived just after an empty queue check, and a shared allocation that could be misaligned if it needed more than page alignment. If the engine died while Stop was closing an input, a track could lose its last committed frame. The writer now fills that gap with silence even on the first frame, preserving any timed lead-in and samples already delivered.

| Check | Procedure | Observed result |
| --- | --- | --- |
| Format, layout, size limits, licences, script tests | the commands in `AGENTS.md`, `check-limits.py` | Passed |
| Strict Clippy | workspace; engine with `test-gates`; workspace with native PipeWire | No warnings |
| Engine tests | `-p daw-engine --features test-gates` | 1,115 passed, 0 failed |
| App tests | two runs as usual, two with `RUSTY_SHARED_AUDIT=1` | 2,235 passed in each, 0 failed |
| Other crates | `daw-core`, `daw-plugin-host`, `daw-stretch`, `daw-tines-pcm`, `daw-web-instruments` | 568 passed, 0 failed |
| Engine with native PipeWire | `--lib --features native-pipewire` | 779 passed, 0 failed |
| Allocation guard in release | `rt_no_alloc`, also with `native-pipewire,rt-guard` | 100 and 103 passed, 0 failed |
| Plug-ins through CI's CLAP and VST3 fixtures | the 11 commands of the CI job, isolated | Passed |
| Same sound | `tests/engine_process.rs`, `tests/parallel_render.rs` | Bit for bit the same in both processes: playback, live edits, Session launches, knobs, a take, and with render workers |
| Engine killed at any moment | 36 kills while a stream opens, in the middle of blocks and during graph swaps | All noticed. Afterwards the song is the same, bit for bit. On `0c9d5d8` the loss was noticed within 4 ms and the next engine ready within 16 ms |
| Engine killed while recording | the app, 16 takes; 32 more on an earlier commit | Every take readable and complete up to the kill. The 16 have no break. One of the 32 has two, from the problem in section 4 |
| Sound of a plug-in | the app: load a state that no file holds, kill the engine, save | In the saved file. Before the fix it was lost |
| Overload | RealtimeKit, `overload_costs_priority_and_not_the_engine` | The threads lose their priority, and the engine stays |
| A thread that never sleeps | by hand, on an earlier commit | With the first rules the kernel ended the engine after 97 s. With these it was alive after 240 s, when the test ended |
| A thread that RealtimeKit refused | by hand, `a_refused_thread_is_asked_for_again` | Without the fix never granted, with it after 23 s |
| JACK | the app through PipeWire's JACK library, null sink | Connected, both outputs linked, no message |

### Several cores on an ordinary account

Rendered in an engine process at the pace of a sound card, with RealtimeKit and no sound card: 5 alternating pairs of 10 s, without workers against the three an ordinary account gets. Medians. The tracks have drum racks, samplers, synths and audio loops, an equaliser and a compressor each, and two reverbs. "Live" adds notes and graph swaps.

| Song, frames per callback | p99, µs | p99.9, µs | Late blocks | Audio threads, % of one processor |
| --- | --- | --- | --- | --- |
| 16 tracks live, 128 | 449 → 226 | 536 → 254 | 0 → 0 | 9.6 → 11.6 |
| 48 tracks, 128 | 1184 → 386 | 1457 → 450 | 0 → 0 | 30.3 → 33.3 |
| 48 tracks live, 128 | 1045 → 360 | 1422 → 451 | 0 → 0 | 25.8 → 29.1 |
| 96 tracks live, 128 | 1950 → 624 | 2733 → 856 | 49 → 0 | 50.4 → 54.9 |
| 16 tracks live, 256 | 773 → 349 | 1022 → 387 | 0 → 0 | 9.4 → 11.3 |
| 48 tracks, 256 | 1997 → 717 | 2955 → 785 | 0 → 0 | 29.8 → 32.7 |
| 48 tracks live, 256 | 2036 → 658 | 2780 → 790 | 0 → 0 | 25.7 → 28.0 |
| 96 tracks live, 256 | 3922 → 1085 | 5363 → 1608 | 21 → 0 | 49.6 → 54.2 |

A callback of 128 frames has 2,667 µs, one of 256 frames 5,333 µs. The worst single pair still cut p99 by 34%.

### The running app against `main`

Release builds, `main` at `746bb33`, PulseAudio with a null sink. Medians of 5 alternating pairs with 16 tracks and 3 with 48, 12 s each, in % of one processor. The private screen draws in software, about 192% in every run, which is left out. Every run was checked for sound. The new version had no gap and no xrun in 16 runs. An earlier series against `ae87c6d8` gave the same picture.

| Song and account | Audio threads | Whole app without drawing |
| --- | --- | --- |
| 16 tracks, own real-time permission | 45.4 → 32.4 | 81.0 → 68.0 |
| 48 tracks, own real-time permission | 79.8 → 70.8 | 115.3 → 102.8 |
| 16 tracks, ordinary account | 21.0 → 24.2 | 56.2 → 59.5 |
| 48 tracks, ordinary account | 52.7 → 62.7 | 85.5 → 96.8 |

With its own permission an account played on several cores before. An ordinary account played on one, so there the other cores cost something.

The separate process itself costs almost nothing. The same program with audio in the app and in the engine process, medians of 3 pairs with 16 tracks and own permission:

| Audio in | Idle | Playing, with drawing | Memory | Opening a stream | Play reaches the engine, mean and worst |
| --- | --- | --- | --- | --- | --- |
| the app | 8.4% | 259.0% | 170 MB | 10.8 ms | 3.5 and 4.3 ms |
| the engine process | 8.4% | 258.8% | 173 MB | 11.9 ms | 3.5 and 4.3 ms |

### The brief's gates

| Gate | Result |
| --- | --- |
| p99 at least 20% lower on an ordinary account, p99.9 below 80% of the period, no late block | Met without a sound card: 47 to 74% lower, p99.9 at most a third of the period |
| Idle at most 1 point more | Met: the same |
| 16 tracks at most 5% more processor time | **Missed on an ordinary account:** 6% more, 3.3 points (8% in the earlier series). With own permission 16% less |
| 48 tracks at most 10% more | **Missed on an ordinary account:** 13% more, 11.3 points (15% in the earlier series). With own permission 11% less |
| At least 30 kills, reported within 1 s, ready within 2 s, save and undo work | Met without a sound card |
| No edit, frame or stored plug-in state lost | Met in tests, with the exceptions in section 4 |
| Latency at most 0.5 ms more, measured by loopback | Not measured |
| No dropout on real devices, two families of distributions | Not tested |

## 4. Known issues and limitations

- **Recording through PulseAudio loses sound under load.** This is older than the engine process and worse without it. In 12 takes each, under the same load, there were 71 breaks with audio in the app and 31 with the engine process. Rusty counts no dropped frames. The likely cause is that `open_pinned_capture` asks for a buffer of a single fragment (`max_length`). It needs its own fix, and should be the next one for recording.
- This is crash isolation, not a security sandbox. Both processes run as the same user. A bug that writes to random memory in the engine can damage other engine data, but not the project.
- After a crash, the app never frees the graph that was playing. Its size stays in use until Rusty is closed.
- A hung engine is noticed after 2 seconds. A sound server that hangs while a stream opens can hold up the window for up to 20 seconds.
- Exports, the browser's preview player, plug-in bridge threads and native PipeWire (off by default) still run in the app.
- A take that is interrupted because the engine ended uses the existing message about a lost input device.
- Closing a stream requests plug-in settings in the background, including during recording. Unannounced changes in a plug-in that is already gone or under Session automation keep the previous state: [see the rules](../ENGINE_PROCESS.md#when-something-goes-wrong). Save and Close ask the user to try again while replies are pending.
- When repeated overload or continued refusal costs the workers their priority, only the terminal says so. Playback can continue on one core. Changing priority cannot undo work already claimed.
- The memory check twice mistook a test's own output buffer for private data read by the engine. The tests now identify the exact output range. Why the earlier list missed it is unknown.
- A rehearsal covers nine blocks after each kind of hand-over. Data that is first read later needs a test that plays that far. CI runs the app tests a second time for this, in a job of its own. On its slow computers fewer hand-overs are rehearsed than here, because one renderer is held up for a second at most.
- What is sent right after a live edit, for a channel that only the new graph has, can still reach the old graph and do nothing. A new graph brings its own values, so nothing audible is expected. `main` does the same.
- Some plug-in start tests measure how fast a plug-in answers and fail now and then on an overloaded computer. `main` does the same. The shared-memory check makes that worse: when it holds up the callback by 80 ms, they fail every time. CI leaves them and two other tests that measure time to the ordinary app job. They were the only ones to notice when the list of values set by hand was not shared. `stop_gives_a_plugin_its_own_value_back` now does that, in a real engine process.

**Not tested:** physical sound cards and interfaces, round-trip latency, a real JACK server (only PipeWire's JACK library with a null sink), listening, other distributions, 96 kHz, runs longer than a few minutes.

## 5. What remains: next priorities

1. P1: play and record on a real interface for an hour, at the usual buffer size. Accept when there are no more dropouts than before and the latency is the same.
2. P1: listen to a finished song in both modes. `RUSTY_ENGINE_PROCESS=0` keeps audio in the app.
3. P1: fix the PulseAudio recording loss described above. Accept when 12 takes under the same load have no break.
4. P2: move native PipeWire into the engine process before it becomes the default.

## 6. Git state and deliverables

- Branch `claude/engine-process`, including `main` at `1d378ff`. The pull request names the exact commit, review and checks.
- Not installed.
- [Design and rules](../ENGINE_PROCESS.md). Tests: `crates/daw-engine/tests/engine_process.rs`, `crates/daw-engine/src/process/heap_tests.rs`, `crates/daw-ui/src/studio_graph_build_tests.rs`, `crates/daw-ui/src/studio_plugin_start_tests.rs`, and unit tests in `crates/daw-engine/src/process/`, `crates/daw-engine/src/parallel.rs` and `crates/daw-engine/src/realtime.rs`.
- Tests ran in throwaway homes with private displays and sound servers. The owner's profile and projects were not touched. No private paths, recordings or core dumps are included.

## 7. Next-agent handoff

Read [the rules](../ENGINE_PROCESS.md) before you add anything that the audio callback reads. Build it inside `process::shared`, and run the app tests that play it with `RUSTY_SHARED_AUDIT=1`. When the check reports a block, `RUSTY_SHARED_AUDIT_SIZE=<bytes>` prints where it was allocated.

Test RealtimeKit with `prlimit --rtprio=0:0`, because a direct permission hides that path. It answers 25 requests in 20 seconds, so wait between tests. To measure the running app, give every start its own home and check that sound comes out. After a kill, the next start in the same home shows RECOVER SESSION and does not play. My first comparison measured exactly that, and I threw it away.

Whoever changes when workers wake must keep `tests/render_workers.rs` green: a block that is suddenly heavy has to get its help while the first track still renders.
