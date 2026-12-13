<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 110–130 plugin transport checkpoint

## What changed

- Reconciled the editor branch with current `main` at `d7fc706`.
- Added the fixed 80-byte plug-in transport header and timeline in
  `daw-engine`; the engine now publishes tempo, meter, beat/second position,
  bar start, loop bounds, project frame, playing and recording state.
- Added CLAP transport events and VST3 transport-context updates.
- Kept control/editor/state traffic on pipes and extended the CLAP shared-memory
  slot with the validated transport header.
- Preserved the existing CLAP main-thread/editor split and shared-memory
  shutdown/slot validation.

## Verification

- `cargo +1.97.0 fmt --all -- --check` — passed.
- `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` — passed.
- `cargo +1.97.0 test -p daw-plugin-host --locked` — 9 unit tests, 3 editor/IPC
  integration tests, 3 parameter/shared-memory tests passed.
- `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` —
  47 passed.
- Transport header round-trip and worker delivery test — passed.
- Third-party notices were regenerated and checked at `4e12530`.
- `cargo +1.97.0 test --workspace --locked` — 913 passed, 0 failed, 25 ignored.

## Known limits

The pinned `vst3-host` 0.11.1 API exposes processor, controller, view and state
through one `Plugin` object and does not provide separate ownership handles.
The required VST3 dual-/single-component fixture split and VST3 shared-memory
audio path therefore remain pending an approved upstream API/dependency change.
Dynamic latency/tail callbacks, PDC re-padding and the remaining host
extensions are also pending. No real VST3 editor, physical audio or owner
listening acceptance was claimed.

## Git

Branch `launch/03a-integration`; tested candidate `2437f60`; no PR, push, merge
or install. The pre-existing untracked
`docs/agent-reports/2026-12-03-launch-03a-independent-resume.md` was preserved.
