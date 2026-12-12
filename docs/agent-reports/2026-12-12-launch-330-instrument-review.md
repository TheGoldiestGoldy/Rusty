# Brief 330 instrument graph review fixes

Status partial. This checkpoint covers native instrument racks and the audio graph review findings. Branch `codex/330-racks-macros`, worktree `/home/johnny/.codex/worktrees/brief330/Rustie`.

## 1. Implementation

- `crates/daw-engine/src/graph.rs` checks the upstream MIDI FX and every leaf before adopting a rack’s voices. If any branch needs replacement, the Arrangement chase starts the held note once through the common MIDI lane. The renderer applies channel selection to aligned branch audio.
- `crates/daw-engine/src/graph/device_rack.rs` and `graph/instrument_rack.rs` cover selector switching across unequal latency, changed upstream note transforms and replacement of one instrument leaf.
- `crates/daw-ui/src/studio_instrument_sources.rs` and `studio_live_params.rs` derive leaf source keys from instrument, sample and SoundFont bank identity. `studio.rs` keeps the Session Pre FX tap gated independently of the raw input to the track’s inserts. `studio_device_racks.rs` tests held notes with both a real bundled test SoundFont and a native instrument, and the gated tap through a reverb tail.

## 2. Current state

The focused regressions exercise the normal Studio compiler and capture generated sample buffers. This pass did not capture a running desktop window or listen to physical output.

## 3. Verification

| Check | Command | Result |
| --- | --- | --- |
| Instrument graph | `cargo +1.97.0 test --locked -p daw-engine --lib graph::instrument_rack` | 5 passed |
| Audio graph | `cargo +1.97.0 test --locked -p daw-engine --lib graph::device_rack` | 5 passed |
| Studio | `xvfb-run -a cargo +1.97.0 test --locked -p daw-ui device_rack_studio_tests` | 8 passed |
| Release callback | `cargo +1.97.0 test --locked --release -p daw-engine --test rt_no_alloc rack` | 4 passed |
| Formatting and whitespace | `cargo +1.97.0 fmt --all -- --check` and `git diff --check` | Passed |
| Strict Clippy | `cargo +1.97.0 clippy --locked -p daw-core -p daw-engine -p daw-ui --all-targets -- -D warnings` | Flagged a redundant test-only `SessionLaunch` clone at the commit below. Removed in the subsequent worktree. |

## 4. Limits

External rack instruments and plug-in inserts still need stable worker ownership, state capture, timing and sidechain integration. Nested native sample project ownership, live macro controls, MIDI learn, branch editing and rack preset recall remain open at this checkpoint.

## 5. Next milestone

Wire rack preset save and insertion through the existing Library. Verify that recalled children and macro destinations receive fresh IDs and the saved values survive. Continue with live macro controls and the remaining product adapters before opening a PR.

## 6. Git and evidence

Product checkpoint `c3ca482004597ca596d94fe748b5244ca08b8a2e`, tree `39a02d4c8fe55e5c667f7ede8b1dfd1da91afe1e`. No push, merge or install. Shared storage after focused tests 34.28 GB of 60 GB. Test output in `/tmp/rusty-330-review-{instrument,selector,studio,rt,clippy}.log`. Nothing to archive.

## 7. Handoff

Read the current numbered [330 handoff](/home/johnny/Desktop/Rustie-launch-plan/manual-launch/330-build-parallel-racks-and-macro-mapping.md) and verify the current branch before building. Use the existing shared Cargo lock. Record the assigned project version when integrating current main. Preserve older fixtures and claim independent review only for its exact approved revision.
