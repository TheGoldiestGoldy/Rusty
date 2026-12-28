# Rusty Agent Report: 2026-12-28 / Audio engine process

> **Status:** Partial. Process-level tests and a real RealtimeKit test passed; editor qualification and independent review are not yet complete.
> **Workspace:** Isolated `engine-process` checkout on `claude/engine-process`.
> **Agent and date:** Codex, 2026-12-28 UTC.

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Process and memory | `crates/daw-engine/src/process/`, `crates/daw-engine/src/driver_process.rs` | The editor starts a helper before spawning threads. A child of that helper owns the device callback and render workers. The live graph and its queues use a dedicated shared mapping. | Process tests passed |
| Capture | `crates/daw-ui/src/studio_capture_process.rs`, `studio_recording.rs` | The recording callback writes into shared queues. The editor keeps the take writer and the project. | Device qualification pending |
| Recovery | `crates/daw-ui/src/studio_audio_health.rs`, `studio_output.rs` | Report engine loss in the editor, stop the transport, finalize the interrupted take, and wait for Play before opening again. Refuse repeated crashes rather than moving playback into the editor. | Fault tests passed; end-to-end take interruption pending |
| Real-time limits | `crates/daw-engine/src/process/limits.rs`, `realtime.rs` | Accept the RealtimeKit CPU limit only in the engine. Demote during overload and request real-time scheduling again afterward. | Real service test passed |
| Sharing checks | `crates/daw-engine/src/process/audit.rs`, `crates/daw-ui/src/studio_graph_build_tests.rs` | Audit outgoing callback data and check that the project remains outside shared memory. | App audit pending |

## 2. Current state and real screenshots

The first isolated Xvfb/PulseAudio run opened a separate engine and showed the engine-loss message when pressing Play triggered a crash. Its stack resolved to `ArrangementSequencer::revision`. The sequencer box was allocated in the editor; the graph test separately found editor-only resident PCM. The sources now allocate both in shared memory. Those first-run results are failure evidence, not proof of working playback.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Format and layout | `cargo +1.97.0 fmt --all -- --check`; `python3 scripts/check-source-layout.py` | Passed |
| Process integration | Isolated `cargo test -p daw-engine --features test-gates --test engine_process` | 15 passed before the sequencer, resident PCM and scene-clock fixes. Includes bit-identical output with live changes and parallel rendering, matching in-process take PCM, and handling kill, signal crash, stuck open/close, refused open, panic and crash loops. |
| RealtimeKit | `RUSTY_REQUIRE_RT_TEST=1 prlimit --rtprio=0:0 -- <engine_process> --one overload_costs_priority_and_not_the_engine` | Passed on the real system service; no direct real-time priority was available to the fixture. The engine regained real-time priority after a 100 ms overload warning. |
| Editor and plug-in fixtures | `cargo +1.97.0 build --locked -p daw-ui -p daw-plugin-host -p rusty-test-clap` | Built before the graph fixes. The earlier broad audit did not have these fixtures. |
| Editor graph, PulseAudio and recovery | Realtime Arrangement and Session graph fixture; private Xvfb display, null sink and null source | Retesting with the graph fixes. No physical device or listening test. |

## 4. Known issues and limitations

- This is crash isolation, not a security sandbox. Both processes run as the same user. A corrupt render can damage the shared audio mapping, not the editor's private project address space.
- If the engine dies halfway through changing a graph, the app leaves that engine's loan alone until exit rather than dropping potentially inconsistent objects.
- Native PipeWire playback, browser preview, exports, and plug-in bridge threads retain their existing process placement. Plug-in worker processes still own their DSP and state.
- Other distro families, physical ALSA/JACK routes, round-trip latency, and listening acceptance are not tested.

## 5. What remains: next priorities

1. Finish the app memory audit and exercise playback, recording, and engine loss on private devices. A scope miss or an unknown pointer that a callback may dereference blocks the draft.
2. Test the final base, including release `rt_no_alloc`, then collect paired device timing and recovery results. Keep software-loopback evidence distinct from physical latency and sound.
3. Get an independent review of the exact eventual head before pushing a draft. Do not merge or install without owner authorization.

## 6. Git state and deliverables

- Implementation branch `claude/engine-process`, based on `4a9d9af` at the time of this checkpoint. Not committed, pushed, merged, or installed.
- [Engine process design](../ENGINE_PROCESS.md), process integration fixture, app graph audit, and changelog entry are in the checkout.
- Private QA uses generated fixtures and a disposable profile. Test runner reported the real profile unchanged. No captures, core dumps, or user projects are included.

## 7. Next-agent handoff

Read [the process rules](../ENGINE_PROCESS.md) before adding render-side data. Run the focused graph test with `RUSTY_SHARED_AUDIT=1` and the engine-process fixture in an isolated profile. RealtimeKit fallback must be tested with `RLIMIT_RTPRIO=0`; direct grants are not evidence of that fallback. Coordinate use of the shared build lock and rerun after integrating the renderer PR.
