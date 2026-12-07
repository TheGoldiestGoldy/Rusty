<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: saved automation targets and device identity

**Status:** Partial 07A implementation for independent review. Worktree: `/home/johnny/Projects/Rustie-wt/07a-param-contract`, branch `launch/07a-param-contract`.

## What changed

- `crates/daw-core/src/{model,instruments,migrate,params}.rs`: schema 5 persists native instrument UIDs, track device/send targets and master lanes. Migration and repair use deterministic collision-free IDs. Ambiguous IDs are retired rather than retargeting a saved lane. Native parameter lookup checks both ownership and the device kind's parameter table.
- `crates/daw-ui/src/studio_channel_clipboard.rs`: copy, duplicate and paste allocate distinct native device IDs and remap only the copied lanes. The source track and unresolved lanes are preserved.
- `crates/daw-ui/src/studio_instrument_sources.rs` and the native editor files: native live handles and MIDI source state keys use instrument identity. Replacing a device of the same kind gets a separate handle; knob/preset edits retain the original one. Offline banks are still isolated. Installing another project clears old instrument handles.
- `crates/daw-core/tests/project_fixtures.rs` and `fixtures/projects/`: prior fixtures are retained. The v5 fixture and key list cover each new target and native instrument UID. Tests cover deterministic migration, preserved v4 payloads and automation, orphan and collision repair, ownership, reorder and save/reopen.
- Follow-up in `crates/daw-ui/src/{studio_automation,studio_sends,studio_export}.rs`: saved master volume lanes use the existing gain-ramp/chase path. Live mixer updates respect a playing Arrangement master lane. Session retains its manual fader behavior.

## Verification and visible state

The identity changes are primarily persistence and graph compilation changes. No new lane picker, screenshots, hardware tests or listening evidence.

- Rust 1.97.0: `cargo test --workspace --locked` passed 689 tests (685 at the baseline), zero failed, 16 ignored. `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo fmt --all -- --check` and `git diff --check` passed.
- `cargo test -p daw-engine --release --locked --test rt_no_alloc` passed 37/37 at the saved-target checkpoint. The master fader uses the existing engine ramp code.
- `cargo test -p daw-ui --locked master_fader_automation_matches_export_and_chases_at_seek_and_loop` passed. WAV output was sample-identical to headless playback at callback sizes of 1, 64, 128 and 512 frames. The test verifies master gain chase at seek and loop wrap, and that mixer updates don't replace the active ramp.
- The schema v5 fixture was regenerated via `cargo test -p daw-core --locked --test project_fixtures -- --ignored regenerate_current_fixture`. The complete suite opened and re-saved every previous fixture without modifying the originals. Intermediate test runs caught the old first-wins UID assumption and an invalid limiter parameter index in the new fixture; both were corrected before the green run.

## Remaining work

Complete graph dispatch and bounded native-parameter ramps, the send/master-effect paths, and lane editing. Master volume has playback and export coverage but no new authoring control. Native changes must address the exact graph instance and write per field; polling an atomic UI bank is insufficient for sample accuracy. Add play/seek/loop/export parity for each kind and 64-lane release allocation coverage. Then independent QA and explicit owner approval are required before merging the format change. Recording and override/re-enable are 07B.

## Git and resume

Baseline `569d9a9`; saved-target checkpoint `b9c9c8a` pushed on the existing branch. `origin/main` was the ancestor `5f67737` at verification. Review `docs/PROJECT_FORMAT.md` alongside the preserved schema v4 fixture and the new schema v5 fixture. For graph work, start with `studio_automation.rs::compiled_automation_curves`, `arrangement_schedule.rs::AutomationCurve`, `sequencer.rs`, and `engine.rs::apply_command`. The earlier design report describes open real-time and parity constraints.
