# Queue 39 guided mastering

**Status** · Local implementation of the native Arrangement workflow. Review and integration pending.
**Workspace** · `advanced/q39-current-main`
**Date** · 27 December 2026 UTC

## 1. What changed

| Area | Source | Behavior |
| --- | --- | --- |
| Analysis and decisions | `crates/daw-engine/src/mastering_analysis.rs`, `crates/daw-core/src/mastering_assist.rs` | Measure offline audio, suggest bounded editable settings, and allow untouched playback. |
| Guided controls | `crates/daw-ui/src/studio_mastering_assist.rs`, `studio_mastering.rs` | Scan a song or region, measure a local reference or decoded export, verify a candidate, and insert its exact settings as one undoable edit. |
| Audition | `crates/daw-ui/src/studio_mastering_assist.rs`, `studio_factory.rs` | Render the same short before and after excerpt from one captured input, match by attenuation, and use the existing preview stream. |

## 2. Current state

The guided panel is connected to the native Arrangement render path. The before/after comparison uses temporary in-memory audio, and references are kept as measurements. An isolated Xvfb run with the built-in demo reached Analyze and Verify. After muting the lead and chord tracks, Rusty verified Bass Control and reported a +2.0 dB crest change and a -35.1 dBFS sample peak. The first check exposed clipped controls. A second run showed the corrected scrollable panel, opened Verify, applied the Bass Control chain, and removed it with one Undo. The running-app captures are retained with the private test evidence.

## 3. Verification

| Check | Evidence |
| --- | --- |
| Matched audition checkpoint | 121 focused UI tests passed, including a real PCM pair within 0.1 LUFS and stale playback refusal through a test output. |
| Aligned render checkpoint | 157 focused offline, export, and guided tests passed, including preroll cancellation and long streaming. |
| Native verification checkpoint | 149 focused UI, core, and engine tests passed after main reconciliation. |
| Strict workspace Clippy | Passed with the repository’s CI toolchain, Rust 1.97.0. |
| Full workspace tests | 3,575 passed, 0 failed on Rust 1.97.0 before the panel layout follow-up. |
| Release callback tests | 99 passed, 0 failed, 1 ignored. Engine source remained unchanged during the panel follow-up. |
| Updated UI layout | 159 focused UI tests passed, including mastering and guided tests. Workspace Clippy passed again. Xvfb smoke confirmed scroll, Verify, Apply, and Undo. |
| Physical output and listening | Not tested. |

## 4. Known limits

The guided renderer explicitly refuses projects whose active external plug-ins, hardware MIDI destinations, or unsupported spatial devices cannot be reproduced from the captured input. Existing project playback and normal export still use their usual entry points. Wider processor coverage requires faithful saved-state capture and isolated worker parity. Listening acceptance remains open.

## 5. Remaining verification

Review the exact tested head privately before publishing a scoped PR. The full workspace run preceded the final UI-only layout change, which was covered by the focused replay and running-app smoke test. Exercise the installed workflow and listening acceptance separately under the applicable owner gates.

## 6. Git state and deliverables

The implementation is on the isolated Queue 39 branch. Earlier native, cancellation, and audition checkpoints are local commits. No Queue 39 PR, installation, or release was made during these checks.

## 7. Handoff

Use the Queue 39 acceptance criteria in the launch plan and its numbered handoff. Queue 59 should consume the verified analysis and local-reference contracts after integration. The refusal behavior is part of the current native workflow.
