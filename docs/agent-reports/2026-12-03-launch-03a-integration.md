<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 03A editor integration checkpoint

## Implementation

Merged `origin/main` at `5f677372a706b51cc421e22d9d70f7328bbe54c0` into the existing 03A integration branch, preserving the launch 29 compliance work and regenerating notices from the merged Cargo.lock. Added the schema-4 insert IDs required by two existing editor tests. Editor window wishes now follow an insert's stable UID rather than its chain position, so removing or moving a different plug-in does not reopen the wrong window. A stopped monitor also rebuilds its graph when editor windows are active, so it does not retain workers for removed inserts. Added a removal/reorder regression.

The Xvfb editor tests now ask Xvfb to select and reserve a display atomically and retain a client connection for the test lifetime. An earlier run after display allocation but before the persistent connection failed with `ConnectionReset`; after the fix all three focused CLAP editor tests passed under Xvfb, including 20 open/close cycles. No user desktop or project was modified.

## Blocking VST3 limitation

Do not merge or claim 03A complete. `vst3-host` 0.11.1 exposes a single exclusive plugin object for editor and processor. The current isolated worker locks that object for GUI work and audio processing. While an editor operation holds the lock, audio blocks can wait 100 ms before dry/silent fallback; state/refresh requests can wait without that bound. The 512-frame bridge budget is approximately 10.7 ms at 48 kHz. Parameter report methods also call VST3 controller getters/formatters from the worker audio thread. No physical listening or real VST3 editor was verified.

An independent source audit found no supported concurrent editor handle in the MIT-licensed host crate. A safe repair needs a tested upstream or vendored host change splitting controller/view/run-loop ownership on the creation thread from processor/audio ownership while retaining the same plugin instance, with bounded parameter/feedback queues and coordinated state, lifecycle and COM teardown. Test with a purpose-built VST3 whose editor sleeps at least 150 ms while effect DSP produces distinguishable output; exercise both effect and sustained instrument, both component layouts, parameter feedback, state and teardown, and assert actual PCM as well as bridge deadlines across 20 cycles. Merely returning earlier on lock contention would still substitute dry/silent audio and does not meet 03A.

## Verification and handoff

With Rust 1.97.0, `cargo test --workspace --locked` passed 678 tests, 0 failed, 16 ignored (baseline not independently rerun). Strict workspace Clippy, `cargo fmt --all -- --check`, and `git diff --check` passed. Release `rt_no_alloc` passed 37/37. The required-X11 CLAP editor tests passed three additional consecutive runs after the connection fix. `python3 scripts/generate-third-party-notices.py --check` passed after regeneration. Existing fixture and integration tests do not establish VST3 no-dropout, real desktop interaction, Wayland operation or subjective sound. Independent review remains required; no schema bump, launch publication, merge or install performed.
