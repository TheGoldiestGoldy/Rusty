# Brief 440 · Arrangement capture resumption · 12 December 2026

**Status** · Stop and Pause queue repair implemented. The mid-clip and crossfade replay defect described below was fixed later the same day; see [the overlap and replay hardening report](2026-12-12-launch-440-capture-overlap-and-replay-hardening.md). This file records the state at the resumption checkpoint and remains in PR #132.

## What I implemented

- Resumed `codex/440-session-recording` from the usage-limited agent's clean checkpoint `132d49e91865765d239893b1448b0d30975db0a2`, based on `b78bbf9492f0b94aa81b6443030a72c66a088106`.
- `crates/daw-engine/src/engine.rs` delivers transport Stop for an active Arrangement capture through a dedicated request and acknowledgement. Stop finalizes capture bounds even if the ordinary engine command queue is full.
- `crates/daw-ui/src/studio_output.rs`, `crates/daw-ui/src/studio.rs` and `crates/daw-ui/src/studio_session_performance.rs` use the acknowledged stop when parking the driver and guard playback restart while the take is settling.
- `crates/daw-ui/src/studio_instruments.rs` prevents stopped MIDI audition from replacing the parked graph before the capture closes. The UI continues polling the acknowledgement while stopped.
- `crates/daw-engine/src/session/performance_tests.rs` reproduces a full command queue and verifies the new path stops playback and seals the trace. `crates/daw-engine/tests/rt_no_alloc.rs` exercises the new stop inside the allocation guard.

## Current state

The earlier slot recording and envelope tranches are installed in `b78bbf9492f0`. The app and worker passed the installed manifest check. This pass changed transport behavior and did not add visual UI. The Xvfb fixture exercised Studio's save, reopen, replay and export paths. Desktop interaction and physical listening remain unverified for Arrangement capture.

## Verification

The local wrapper ran with Rust 1.97.0 and the shared Cargo target.

| Check | Result |
| --- | --- |
| `cargo +1.97.0 fmt --all -- --check` and `git diff --check` | Passed |
| `rusty-cargo +1.97.0 test --locked -p daw-engine --lib session::performance_tests` | 3 passed |
| `xvfb-run -a rusty-cargo +1.97.0 test --locked -p daw-ui session_performance_tests` | 2 passed. The monitor guard regression passed. MIDI, audio and mixer movement reopened and rendered sample-identically when capture began before the first launch |
| `rusty-cargo +1.97.0 test --locked -p daw-core --test project_fixtures` | 23 passed, 1 ignored. Persistence source is identical to the stop repair's base |
| `rusty-cargo +1.97.0 test --locked --release -p daw-engine --test rt_no_alloc` | 62 passed, 1 ignored |
| `rusty-cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `python3 -m unittest discover -s scripts/tests` | 25 passed |
| License compliance and notice generator check | Passed |

## Known issues at this checkpoint (since fixed)

GPT-6 Luna independently reviewed `132d49e` and requested changes. During a crossfade, the initial trace captures only the active clip. The engine is also rendering the outgoing clip, and Arrangement replay omits its contribution. A separate local diagnostic captured a sustained audio clip after 320 frames and compared the first 150 captured frames with Arrangement replay. The first captured sample was 0.080000006 and reopened replay produced 0.0. The source checkpoint's test starts the trace before the first clip launch and passes that narrower case.

## Remaining work

Preserve the audio phase and the outgoing fade at the capture boundary. Evaluate already sounding notes and effect tails in the same design review. Add capture-during-playback regressions for resident and streamed audio and for a crossfade. Require the exact combined commit to pass those checks before renewed independent review, hosted CI, merge and installation. The existing 32-bar owner capture and listening check still applies.

## Git and evidence

- The interrupted implementation and transport stop follow-up are committed and pushed on `codex/440-session-recording`. Draft [PR #132](https://github.com/TheGoldiestGoldy/Rusty/pull/132) remains open. No merge or install of Arrangement capture occurred.
- Evidence and the diagnostic patch are in the launch plan's `evidence/440-arrangement-capture-2026-12-12` directory. The stop follow-ups contain only the source and test files above and this report. No private media or credentials are included.

## Next-agent handoff

The live brief 440 Resume handoff records the exact branch tip, acceptance gap and retained evidence. Apply `mid-clip-regression.patch` to the original checkpoint in scratch and run the test named `capture_started_mid_clip_replays_the_same_samples` to reproduce the loss. Validate the recorder with both the engine regression and the normal Studio path. Storage was 37.50 GB before and 37.49 GB after local gates. The shared target was `~/.cache/rusty-build/target`. The G archive mount was unavailable and the small evidence set remains in the launch plan.
