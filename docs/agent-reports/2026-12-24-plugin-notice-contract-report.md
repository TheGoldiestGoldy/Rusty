# Rusty Agent Report: 2026-12-24 / plug-in state-notice contract

> **Status:** Test-only coverage for the existing conservative state-notice behavior; hosted checks and independent review remain open.
> **Workspace:** Isolated checkout of main `0e70d192db5a7096aae6b022af214f0584bccb67`.
> **Agent and date:** Codex, 24 December 2026 UTC

## Scope

PR #292 starts slow plug-in workers off the interface thread. Ordinary automation changes the parameter table without a generic state announcement and the waiting worker is retained. The generic `STATE_DIRTY` protocol message has no origin: an automation-driven state notice and a real plug-in preset change can have the same message. Ignoring it based only on automation ownership would risk losing an opaque preset. The existing narrower module contract allows one conservative restart per waiting request to capture announced state.

This change adds a separate regression for that case without changing production behavior. The ordinary automation test still expects no restart, and the existing actual preset-in-window cases still expect a replacement worker.

## Verification

- Historical red, reproduced on an isolated combined #292 candidate: restoring `mark_state_dirty()` to the old no-restart test produced 3 workers instead of 2. Reproduced independently on exact merged main `0e70d192`, changing only one test line: `a_session_take_starts_once_while_automation_moves_a_running_plugin` failed with the same 3/2 assertion. No production source changed during either reproduction.
- New `a_generic_state_notice_during_automation_restarts_at_most_once_and_keeps_the_take` passed with a real built worker and CLAP fixture. It checks exactly three workers total (one extra), one session ticket and playback-instance increment, the same track/scene and start tick, unchanged tempo and automation data, preserved independent hand-set Mode and captured Level in the replacement, and no new request or worker across 30 further notices.
- Exact focused startup suite: **46 passed, 0 failed, 0 ignored**, including ordinary table-only automation, both genuine preset-in-window tests, cancellation, undo/redo and the new bounded-notice test. `cargo test --offline --locked -p daw-ui studio_plugin_start -- --nocapture --test-threads=1`.
- Production `cargo check --offline --locked -p daw-ui --bin daw-ui`, pinned formatting, source layout, license/provenance and diff checks passed. Strict all-targets Clippy (`cargo clippy --offline --locked -p daw-ui --all-targets -- -D warnings`) also passed.

## Remaining limits

The fixture proves the tested state, take and automation data survive the bounded replacement. It is not a universal proof that every third-party plug-in's opaque state or arbitrary repeated preset changes are preserved. Existing #292 limitations, physical playback/listening, native UI startup and complete owner acceptance remain open. No app/hardware test or workflow dispatch was performed. No production source, schema, dependencies, transport lifecycle or Q14 wheel behavior changed. The only source addition is a focused test and its helper; the report records the distinction instead of promising no restart for every generic notice.
