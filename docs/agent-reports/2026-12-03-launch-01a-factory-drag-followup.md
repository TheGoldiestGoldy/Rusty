# Launch 01a factory Library drag-only follow-up

## What I implemented

Independent review found that factory instruments, kits and samples still inserted on double-click, contrary to the approved layout proposal. `studio_factory.rs` now treats clicks, including double-clicks, as selection; samples still audition when the existing Auto setting is enabled. Existing Library drag payloads and drop handling are unchanged. Tooltips and `docs/UI_UX_SPEC.md` / `docs/ui/LAYOUT_PHASE2_2026-12-02.md` describe the corrected behavior. No audio-engine or project-format changes.

## Current state / screenshots

This corrects behavior in the existing factory browser without changing its layout. Existing screenshots in `docs/screenshots/2026-12-02-layout/` remain representative; no new desktop capture was made.

## Verification

- `cargo +1.97.0 fmt --all -- --check`: passed.
- `CARGO_TARGET_DIR="$PWD/target-197" cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings`: passed.
- `CARGO_TARGET_DIR="$PWD/target-197" cargo +1.97.0 test --workspace --locked`: 677 passed, 0 failed, 16 ignored (baseline 668; prior PR head 676). The added pointer-event test double-clicks each factory row, verifies selection, and checks that the project remains unchanged.
- `git diff --check`: passed. Existing drag delivery tests passed in the workspace suite.
- No speaker listening, physical drag interaction, Wayland capture, or separate review was performed for this follow-up.

## Known issues and honest limitations

Factory Auto audition is an existing user setting; with Auto off, a click selects silently. Listening and physical interaction remain pending. The 01a branch still needs independent review and CI at its new head.

## What remains and recommended next priorities

Independently review and test the updated PR #59, particularly factory samples and device drags, then integrate only after required gates pass. Recheck compatibility after 03A/03B integration.

## Git and files

Branch `launch/01a-layout-audit`, PR #59. Changes are limited to `crates/daw-ui/src/studio_factory.rs`, the two UI documents and this report. Commit and push status is recorded by the coordinator after handoff.

## Instructions for the next agent

Review the final commit and CI, exercise a factory instrument, kit and sample through selection and drag, and preserve the existing user-controlled Auto audition setting. Do not mark audible acceptance complete without listening.
