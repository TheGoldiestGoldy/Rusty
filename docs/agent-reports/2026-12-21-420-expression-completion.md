# Rusty Agent Report: 2026-12-21 / 420 clock, MPE and per-note expression completion

> **Status:** Implemented, locally tested and ready for independent review; final PR/merge/install state is recorded in the launch-plan handoff.
> **Workspace:** isolated worktree `/home/johnny/.codex/worktrees/rusty75-420-validation/Rustie`
> **Agent and date:** OpenCode (DeepSeek V4.1 Flash) · 2026-12-21 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Schema 20 expression model | `crates/daw-core/src/model.rs`, `migrate.rs`, `snapshot.rs`, `tests/project_fixtures.rs`, `tests/fixtures/projects/schema-v20-keys.txt`, `v20-current.slate.json`, `docs/PROJECT_FORMAT.md` | Optional per-note MIDI member channel and tick-relative 14-bit pitch, 7-bit pressure and CC74 curves; v19→v20 identity migration; validation for Arrangement, Session and take-lane clips (16,384-point cap, range/order/duration checks); snapshot memory accounting for expression heap; load/save/fixture/round-trip and malformed-curve tests. | Working |
| Capture and MPE | `crates/daw-ui/src/studio.rs`, `studio_midi_input.rs`, `studio_midi_capture.rs`, `studio_midi_recording.rs`, `studio_session_recording.rs`, `studio_automation.rs`, `studio_rack_plugins.rs` | Settings > MIDI `MPE LOWER ZONE` session opt-in; member-channel pitch/pressure/CC74/poly-pressure capture for Arrangement, Session and Capture MIDI; member-channel filter acceptance; RPN bend-range setup for expressed/MPE channels and rack plug-ins; reset controller snapshots on project install. | Working |
| Playback and export | `crates/daw-engine/src/arrangement_schedule.rs`, `sequencer.rs`, `engine.rs`, `graph.rs`, `session.rs`, `midi_fx.rs`, `native/mda_jx10.rs`, `crates/daw-ui/src/studio.rs`, `studio_export.rs` | Channel-aware Arrangement scheduling, controller and pressure chase, Session `Member` events, SYN-1 member bend/timbre/pressure and stop/seek reset, graph member rest controllers, MIDI FX poly-pressure routing, and export/playback parity test with two equal pitches on separate member channels. | Working |
| MIDI file interchange and editing | `crates/daw-core/src/midi_file.rs`, `note_tools.rs`, `groove.rs`, `crates/daw-ui/src/studio_clip_management.rs`, `studio_steps.rs`, `studio_session_recording.rs` | SMF export of member-channel notes and pitch/pressure/CC74 curves with per-channel RPN range; member-channel SMF import into note curves; channel-aware groove; expression crop/scale/rebasing for split, chop, flam, arpeggiate, quantize, length/scale, legato, glue, consolidate, stretch, repeat and overdub. | Working |
| CLAP and VST3 | `crates/daw-plugin-host/src/clap_stream.rs`, `tests/stream_params.rs`, `tests/fixtures/rusty-test-clap/src/lib.rs`, `tests/fixtures/rusty-test-vst3/src/lib.rs`, `tests/vst3_editor_playback.py` | Reconciled preserved CLAP member-channel expression with #223 v4 protocol/capacity: Tuning/Brightness/Pressure note expressions on channels 2–16, NoteOn snapshots, channel-target events, panic/channel-panic/CC121 reset isolation, channel 0 legacy behavior, raw-MIDI unchanged. Extended real CLAP and VST3 fixtures for targeted member-channel pitch/pressure/CC74 on pipe and shared-memory transports. | Working |
| Clock and Link scope | merged clock engine/UI modules | Re-ran existing clock scheduler (<0.5 ms offline), follower (≤0.1 BPM) and transport tests. Ableton Link remains deferred by the 2026-12-20 owner decision; no Link dependency was added. | Clock verified; Link deferred |
| Realtime guards | `crates/daw-engine/tests/rt_no_alloc.rs` | Added allocation/free guards for member-channel expression scheduling and MIDI FX poly-pressure mapping. | Passed debug and release |

## 2. Current state and real screenshots

No visual redesign. The `MPE LOWER ZONE` checkbox is in Settings > MIDI; its behavior is covered by focused UI tests. A real compiled-app capture can be recorded from the installed build; physical controller/plugin listening was not performed.

## 3. Verification on tested source `60b305979a87410152d7214118e7da380a9974e8` (tree `fa4411b5e1c8fe4b339e02cf3a6c57fe13495883`)

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo +1.97.0 fmt --all -- --check` | Passed (empty output) |
| Strict Clippy | `420-cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed (exit 0) |
| Workspace tests | `RUSTY_TEST_CLAP=/tmp/opencode/420-expression-fixture/librusty_test_clap.so xvfb-run -a 420-cargo test --workspace --locked` | **2,406 passed / 0 failed / 53 ignored** across 39 test binaries (daw-ui 1,210/0/35; rt_no_alloc 86/0/1; daw-engine 561/0/10; stream_params 12/0/1) |
| Release RT | `420-cargo test -p daw-engine --release --locked --test rt_no_alloc` | **86 passed / 0 failed / 1 ignored** |
| Clock suite | `420-cargo test -p daw-engine --locked --test midi_clock` | **4 passed / 0 failed** |
| Real VST3 fixture | `vst3_editor_playback.py` pipe and `--shared` | Both exit 0; Dual+Single effect/instrument all checks including member-channel pitch/pressure/CC74 passed; 0 late/0 substituted |
| Focused core | `420-cargo test -p daw-core --locked` | 292 lib + 21 chord + 2 dynamics + 34 fixtures (1 ignored) + 1 doctest passed |
| Focused plugin host | `420-cargo test -p daw-plugin-host --locked` | 29 bin + 3 editor + 19 LV2 + 2 sidechain (1 ignored) + 12 stream_params (1 ignored) passed |
| Focused UI expression | `420-cargo test -p daw-ui --bin daw-ui --locked expression` | 7 passed / 0 failed |
| Notices / licence / scripts | `generate-third-party-notices.py --check`, `check-license-compliance.py`, unittest scripts | Passed (28 script tests) |

Note: the shared Cargo target was overwritten by another worktree's older CLAP fixture during the first workspace run, so the final workspace run used a privately copied fixture rebuilt from this source (`librusty_test_clap.so` SHA-256 `aea279a1233a43b1d1cc49586e5449b571c207daef806363ee2da23f02c1b981`). The focused plugin-host run had already passed against the same rebuilt fixture. Logs are in `420-worker/expression-validation-evidence/` (`final-clippy-60b3059.log`, `final-workspace-60b3059b.log`, `final-rt-release-60b3059.log`, `final-clock-tests-60b3059.log`, `complete-vst3-pipe-3.log`, `complete-vst3-shm-1.log`).

## 4. Known issues and honest limitations

- Ableton Link and its vendor payload remain deferred by the 2026-12-20 owner decision; two-peer Link validation is not claimed.
- Physical MPE controller, real third-party CLAP/VST3 instrument listening and real-device clock/MIDI acceptance remain owner checks.
- Verified native expression capability is SYN-1 (MdaJx10); other native devices keep their existing single-part contracts unless separately qualified.
- CLAP capability negotiation (`clap_plugin_note_expression`) is not added; the real fixture verifies the note-dialect path and raw-MIDI remains unchanged.
- SMF import maps member-channel pitch/CC74/channel pressure into note curves; channel 0 keeps historical controller lanes for compatibility.
- Older Rusty builds may omit schema-20 expression on resave; projects remain loadable as documented.
- Existing 360 PR #228 and 460 worktree are separate owners; this branch was reconciled with main `f701c55` at testing time and does not claim their remaining acceptance.

## 5. What remains and recommended next priorities

1. Fresh independent read-only review of exact tested source, hosted CI, merge and matched installation from merged main.
2. Owner physical acceptance: MPE controller into SYN-1 and a supported CLAP/VST3 instrument, including stop/seek and export listening; real MIDI clock output/input and hardware MIDI checks.
3. Reconcile any open 360/460 changes against this branch through normal owner workflow; Link only if a later owner decision authorizes it.

## 6. Git state and deliverables

- Branch: `codex/420-expression-complete`; tested source head `60b305979a87410152d7214118e7da380a9974e8`, tree `fa4411b5e1c8fe4b339e02cf3a6c57fe13495883`; base main `f701c55055164832e9f74d65a53e01ee02f56b18`.
- PR/review/merge/install: recorded in the final launch-plan handoff (`420-worker/expression-completion.md` and 420 brief).
- Original preserved checkout and artifact: `/home/johnny/.codex/worktrees/rusty75-420/Rustie` at `a25ab6548b3c31e1e625335c1f4ef97d5af6ac6f`, 54 status entries, diff SHA-256 `52131d7e8988e678c99f41e8fc818b03188d4a52725ee8543f684930b56f6416`; preserved `expression.patch` same SHA-256; untouched.
- Evidence logs: `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/master-plan-75-2026-12-19/420-worker/expression-validation-evidence/`.
- Shared storage: 62.81 GB / 70 GB at final gate; no forced cleanup.

## 7. Next-agent handoff

Read this report, `420-worker/expression-clap.md`, `420-worker/expression-completion.md` and the updated 420 launch brief resume handoff. Reproduce with the shared Cargo wrapper and locked toolchain 1.97.0; preserve the original dirty checkout, fixture hashes, shared lock/storage guard and other owners' worktrees. Do not claim Link, physical listening or hardware acceptance without new evidence.
