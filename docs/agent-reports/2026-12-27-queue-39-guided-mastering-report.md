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

The unchanged scan selects a passage of up to eight seconds with the most active 400 ms windows. Both sides use the same offset. Reference trims are suggested values for manual comparison. There is no reference playback in this panel. During candidate verification, each newly inserted module is checked separately. Readings above 3 dB of reduction for at least 400 ms trigger a bounded back-off even when crest factor holds. The duration is estimated from offline block-end readings, so a change within a block can move a boundary by one block. Earlier master processors do not contribute to this guard.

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
| Earlier isolated export smoke | Measured a four-second reference and decoded the demo export with normalization off at −22.5 dBFS sample peak and −28.0 LUFS. The WAV exports with and without the reference were byte-identical (1,728,068 bytes each, SHA-256 `3a244d710ae5d16f4bad17f486925ea691413b46b821747911d84f64c4e05fb8`). This covers the native demo only. |
| First repair checkpoint | 192 focused tests passed, including anti-phase audio, over-range float audio, project reload, post-Apply output checks and achieved loudness. |
| Native-rate checkpoint | 202 focused tests, 3,610 workspace tests and 92 script tests passed. Strict workspace Clippy passed. Release callback tests passed with 99 passed and 1 ignored. |
| Revised demo smoke | In Xvfb, the bass-only demo showed a low-confidence recommendation. Verify reported −35.1 dBFS and −39.9 LUFS. After Apply, a separate 96 kHz fixture with a single full-scale sample showed a ceiling discrepancy against the −1.0 dBFS limit. |
| Physical output and listening | Not tested. |

## 4. Known limits

The guided renderer explicitly refuses projects whose active external plug-ins, hardware MIDI destinations, or unsupported spatial devices cannot be reproduced from the captured input. Existing project playback and normal export still use their usual entry points. Wider processor coverage requires faithful saved-state capture and isolated worker parity. Listening acceptance remains open.

The exported-file check uses the native rate for fixed-rate mono and stereo files from 8 to 384 kHz. Reference comparison uses the project rate so the same frequency split applies to both sides. Ordinary imports retain project-rate conversion. A regression exposed a full-scale sample in a 96 kHz export that read as −10.04 dBFS after conversion to a 48 kHz project. The output check must catch the original peak.

## 5. Remaining verification

Review the exact tested head privately before publishing a scoped PR. The native-rate checks precede the follow-up for limiterless ceilings and project changes. Refresh checks against the revised candidate. Exercise the installed workflow and listening acceptance separately under the applicable owner gates.

## 6. Git state and deliverables

The implementation is on the isolated Queue 39 branch. Earlier native, cancellation, and audition checkpoints are local commits. No Queue 39 PR, installation, or release was made during these checks.

## 7. Handoff

Use the Queue 39 acceptance criteria in the launch plan and its numbered handoff. Queue 59 should consume the verified analysis and local-reference contracts after integration. The refusal behavior is part of the current native workflow.
