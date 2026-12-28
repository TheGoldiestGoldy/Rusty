# Rusty Agent Report: 2026-12-28 / Audio engine process

> **Status:** Implemented. Not tested on physical devices, and nobody has listened to it.
> **Workspace:** `engine-process` checkout, branch `claude/engine-process`.
> **Agent and date:** Claude, 2026-12-28 UTC.

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Process and memory | `crates/daw-engine/src/process/`, `driver_process.rs` | `main` forks a helper before it starts a thread. A child of the helper owns the device streams, the audio callback and the render workers. Graphs and queues lie in one shared mapping and are handed over by pointer, so the DSP code did not change | Working |
| Recording | `crates/daw-ui/src/studio_capture_process.rs`, `studio_recording.rs` | The recording callback writes into shared queues. The app keeps the take writer and the project | Working |
| Recovery | `studio_audio_health.rs`, `studio_output.rs` | When the engine ends, the app reports it, stops, completes the take and waits for Play. After four engines in a minute it refuses to play for a while | Working |
| Real-time limits | `process/limits.rs`, `realtime.rs` | Only the engine process accepts RealtimeKit's CPU-time limit. On the kernel's first warning it gives up real-time priority for a second | Working |
| Check for shared memory | `process/audit.rs`, `engine/rehearsal.rs`, CI | Tests play the next blocks first in a copy that has only what an engine process has. Compiled only with `test-gates` | Working |

The check found these mistakes, all fixed: the arrangement sequencer, resident audio, the scene clock, long Session clips and their meters, and the list of plug-in values set by hand. The last one would have ended the engine when someone turned a plug-in knob and pressed Stop.

## 2. Current state and real screenshots

@@STATE@@

## 3. Verification

@@CHECKS@@

## 4. Known issues and limitations

- This is crash isolation, not a security sandbox. Both processes run as the same user. A bug that writes to random memory in the engine can damage other engine data, but not the project.
- After a crash, the app never frees the graph that was playing. Its size stays in use until Rusty is closed.
- Exports, the browser's preview player, plug-in bridge threads and native PipeWire (off by default) still run in the app.
- A take that is interrupted because the engine ended uses the existing message about a lost input device.
- A rehearsal covers nine blocks after each kind of hand-over. Data that is first read later needs a test that plays that far.
- Some plug-in start tests time the audio callback and fail now and then on an overloaded computer. `main` does the same: 2 of 5 rounds with 12 busy loops on 16 threads, against 0 of 5 on this branch without the check. With the check, a stall of 50 ms is enough. A plain sleep of 50 ms instead of the check makes the same tests fail.

**Not tested:** physical sound cards and interfaces, round-trip latency, JACK, listening, other distributions.

## 5. What remains: next priorities

1. P1: play and record on a real interface for an hour, at the usual buffer size. Accept when there are no more dropouts than before and the latency is the same.
2. P1: listen to a finished song in both modes. `RUSTY_ENGINE_PROCESS=0` keeps audio in the app.
3. P2: move native PipeWire into the engine process before it becomes the default.

## 6. Git state and deliverables

- Branch `claude/engine-process`, based on `main` at `ae87c6d8`. The pull request names the exact commit.
- Not merged and not installed.
- [Design and rules](../ENGINE_PROCESS.md). Tests: `crates/daw-engine/tests/engine_process.rs`, `heap_tests.rs`, `studio_graph_build_tests.rs`.
- Tests ran in throwaway homes with private displays and sound servers. The owner's profile and projects were not touched. No private paths, recordings or core dumps are included.

## 7. Next-agent handoff

Read [the rules](../ENGINE_PROCESS.md) before you add anything that the audio callback reads. Build it inside `process::shared`, and run the app tests that play it with `RUSTY_SHARED_AUDIT=1`. When the check reports a block, `RUSTY_SHARED_AUDIT_SIZE=<bytes>` prints where it was allocated. Test RealtimeKit with `prlimit --rtprio=0:0`, because a direct permission hides that path.
