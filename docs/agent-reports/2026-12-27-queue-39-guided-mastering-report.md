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

The native Arrangement scan finds up to eight seconds of active audio for a level-matched comparison. The monitor uses temporary audio. Reference files contribute measurements and suggested trims only. Guided playback preserves the library loop preference and sets up a missing device on a worker. Verification tracks each inserted module separately, including releases within blocks. More than 3 dB of reduction sustained for at least 400 ms triggers back-off. The scan uses the export true-peak meter, rolling three-second loudness and relative gating for crest. A region can inform a preview but cannot verify a whole export.

The following paths are relative to the private launch plan directory `Launch Queue/Advanced Development/engineering/diagnostics/`. They are captures of the compiled app at the software commit in section 6. No owner media or captures are included in Git.

- `39-live-confidence-cubic2.png` shows the low-confidence bass recommendation.
- `39-manual-verified-cubic2.png` shows the measurement after Verify.
- `39-manual-applied-cubic2.png` shows the applied Bass Control devices.
- `39-manual-output-cubic2.png` shows the output ceiling warning.

## 3. Verification

Used Rust 1.97.0 and four build jobs. The private wrapper `../engineering/diagnostics/39-run-focused.py` invokes the repository's `scripts/test-local.py` with an additional storage check under the shared lock. Cargo ran through the launch plan's `rusty-cargo` wrapper.

| Check | Command or procedure | Observed result |
| --- | --- | --- |
| Focused suite | `CARGO_PROFILE_TEST_DEBUG=0 python3 -B ../engineering/diagnostics/39-run-focused.py -- adv_q39_` | 171 passed, 0 failed in `39-cubic-focus1.log`, including stale scans, clipped input, display state, device setup, matched PCM and undo/redo. |
| Layout and whitespace | `python3 scripts/check-source-layout.py` and `git diff --check` | Both passed. |
| Running app | `cargo build -p daw-ui --locked`, then `daw-ui --demo` under Xvfb at 1600×1000 with a temporary home and hidden sound devices. Open Mix, mute lead and chords, keep bass, select Master, choose Analyze and scroll to Verify conservative. | Bass Control reported +2.0 dB crest change, −35.1 dBFS sample peak and −39.9 LUFS integrated. |
| Apply and output | Choose Apply conservative. Enter `q39-96k-check.wav` in the exported file field and choose Measure output. Fixture is a one-second stereo 96 kHz PCM16 test signal with a full-scale sample at frame 48001. | Four verified settings applied. Output measured −0.0 dBFS against a −1.0 dBFS ceiling and showed the discrepancy. |
| Undo | Run `adv_q39_ui_apply_is_one_undo_step_restoring_previous_chain` and `adv_q39_ui_apply_writes_exact_values_through_undo_and_redo` in the suite above. | Both passed. The keyboard attempt after output measurement displayed a zoom status, so this run does not establish keyboard Undo. |
| Physical output and listening | No hardware session. | Not tested. |

## 4. Known limits

The guided renderer explicitly refuses projects whose active external plug-ins, hardware MIDI destinations, or unsupported spatial devices cannot be reproduced from the captured input. Existing project playback and normal export still use their usual entry points. Wider processor coverage requires faithful saved-state capture and isolated worker parity. Listening acceptance remains open.

The exported-file check uses the native rate for fixed-rate mono and stereo files from 8 to 384 kHz. Reference comparison uses the project rate so the same frequency split applies to both sides. Ordinary imports retain project-rate conversion. A regression exposed a full-scale sample in a 96 kHz export that read as −10.04 dBFS after conversion to a 48 kHz project. The output check must catch the original peak.

## 5. Remaining verification

Run formatting, strict Clippy, workspace, release callback, scripts, layout and licence checks on the final revision. Record the results against the immutable review commit in the handoff. Obtain independent review before updating the PR, then check hosted CI and outstanding findings. Installation, physical monitoring, listening and owner acceptance remain separate.

## 6. Git state and deliverables

- Worktree `q39-current-main`, branch `advanced/q39-current-main`, base `e29547d932e9c21f21d80a9f632805e200f3c2ed`.
- Tested software HEAD `d963cd88417e3395d3bf470766a975fbf789ce60`, tree `88ac299e717f9c616f7bd0373e9a562dffc7af9b`. Committed locally, clean before this report-only follow-up. At capture time [PR #407](https://github.com/TheGoldiestGoldy/Rusty/pull/407) still pointed at `d16005561d3fa365ed1a791aad3b5b7f6c149ec2`. No installation or release.
- Reviewed the changed paths and searched added lines for credentials, private paths and unrelated URLs. The screenshots in section 2, audio fixture and build logs stay in the private diagnostics directory.
- Changed paths relative to the base from `git diff --name-only origin/main HEAD` follow.

```text
CHANGELOG.md
crates/daw-core/src/lib.rs
crates/daw-core/src/mastering_assist.rs
crates/daw-core/src/mastering_assist/rebuild_tests.rs
crates/daw-core/src/mastering_assist_tests.rs
crates/daw-engine/src/audio_file.rs
crates/daw-engine/src/beat_effects.rs
crates/daw-engine/src/effects.rs
crates/daw-engine/src/effects/dynamics.rs
crates/daw-engine/src/graph.rs
crates/daw-engine/src/lib.rs
crates/daw-engine/src/mastering_analysis.rs
crates/daw-engine/src/mastering_analysis_tests.rs
crates/daw-engine/src/offline.rs
crates/daw-ui/src/studio.rs
crates/daw-ui/src/studio_export.rs
crates/daw-ui/src/studio_factory.rs
crates/daw-ui/src/studio_mastering.rs
crates/daw-ui/src/studio_mastering_assist.rs
crates/daw-ui/src/studio_mastering_assist_tests.rs
crates/daw-ui/src/studio_sends.rs
crates/daw-ui/src/studio_soundfont_library.rs
crates/daw-ui/src/studio_soundfont_library_tests.rs
docs/agent-reports/2026-12-27-queue-39-guided-mastering-report.md
```

## 7. Handoff

Use the Queue 39 acceptance criteria in the launch plan and its numbered handoff. Queue 59 should consume the verified analysis and local-reference contracts after integration. The refusal behavior is part of the current native workflow.
