<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 03A — VST3 ownership decision and synthetic regression

**Status:** Partial. Draft #55; implementation checkpoint for independent review.

## 1. Implementation

`daw-plugin-host/src/vst3_stream.rs` tags timely busy-editor substitutions on the reply wire. `daw-engine/src/plugin_editor.rs` defines that bit. `daw-ui/src/studio_live_plugins.rs` forwards the aligned payload through `daw-engine/src/live_plugin.rs`, which counts the substitution in the existing missed-processing counter. No new callback work is required.

## 2. Observable behavior

No visual change. An on-time dry effect or silent instrument reply now appears in missed-processing telemetry. The aggregate counter includes both these substitutions and existing misses; wire-level stress tests should count them separately.

## 3. Verification

The worker's synthetic test supplies a busy acquisition directly to the real packet loop and checks effect dry PCM, instrument silence, state failure, and subsequent control reply framing. A bridge test checks exact alignment and a single counted miss when the fallback arrives in time. No real VST3 editor, physical audio, or hands-on desktop testing was performed in this pass.

Rust 1.97 `RUSTY_REQUIRE_X11_TEST=1 cargo +1.97.0 test --workspace --locked`: 696 passed, 0 failed, 16 ignored (`target/03a-split-final.log`). An earlier run of the existing CLAP stress test measured a 26.4 ms reply against a 10.7 ms limit; the unchanged test passed in the final suite. This is timing variability, not evidence that CLAP behavior changed.

`cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings`, `cargo +1.97.0 fmt --all -- --check`, `git diff --check`, the generated-notice check, and the repository compliance guard passed. Release RT and build commands and results are tracked in the 03A resume entry and `target/03a-split-final-{rt,release}.log`.

## 4. Decision and blocker

Pursue an upstream split API for the pinned MIT `vst3-host` crate before changing Rusty's hosting architecture. In 0.11.1 `Plugin::internal` is crate-private and `PluginImpl` owns `IComponent`, `IAudioProcessor`, `IEditController`, the view and callback machinery together. `RealtimePluginRunner::new` consumes the whole `Plugin`; its `RtControl` exposes MIDI, block-start parameter control, transport, and owner-thread teardown, but no view, controller or state endpoint. `queue_processor_parameter_at` is crate-private; the public `set_parameter_at` mirrors to the controller. An external wrapper cannot separate the resources safely. Replacing the backend, vendoring or changing the approved dependency is outside this checkpoint. There are no dependency, license, or generated-notice changes.

The pinned host already defers the parameter **write** mirror when called off its control thread. The Rusty streaming path still invokes `get_parameter`, `format_parameter`, and `save_state` on the worker audio thread; their implementations directly reach controller getters, formatting, and (for dual components) `IEditController::getState`. The existing write deferral is useful for an upstream split but does not fix those calls or the shared mutex.

## 5. Next acceptance checkpoint

1. Agree on an upstream API where main owns controller, view, run loop, state and module teardown, and audio owns the processor, sample-offset inputs and processor outputs. Account for single-component interface identity as well as dual-component connection points; main-thread state capture must not take a lock spanning editor work and processing.
2. Add synthetic dual- and single-component fixtures asserting thread domains. Barrier-block attach/remove, resize, and timer/fd callbacks while processing. Compare effect and held-instrument PCM to closed-editor runs while moving parameters and capturing state; verify neither late replies nor substitutions across 20 cycles.
3. Verify sample offsets, bounded feedback queues, state restore, shutdown during editor activity, module lifetime, real VST3 fixtures, and independent QA. Owner trial remains: insert Surge XT, open EDIT, play during repeated close/reopen, turn a knob and compare card feedback, then save/reopen with editor closed.

## 6. Git

`launch/03a-integration` resumed at `f69745534dcdfc4f2a366ac0a1f803837a2bf92b` in the existing 03A worktree. Draft [#55](https://github.com/TheGoldiestGoldy/Rusty/pull/55) is the existing delivery branch. No merge or install.

## 7. Handoff

See the launch plan's 03A resume entry for the pushed SHA and verification. 03B remains separate.
