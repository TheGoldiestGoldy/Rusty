# Rusty Agent Report: 2026-12-18 / UX18-01 Pulse fixed-buffer follow-up

> **Status:** Implemented / Partial. The fixed PulseAudio stall remains outside a safe Rusty runtime repair; the opt-in probe and evidence reporting were made more truthful and robust.
> **Workspace:** `/home/johnny/.codex/worktrees/ux18-01-audio/Rustie`
> **Agent and date:** OpenCode GPT-6.2 Sol, 2026-12-18 Lisbon

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Probe facts | `crates/daw-engine/src/bin/daw-audio-probe.rs` | Print opened route, requested/selection/backend buffer facts, callback range, and explicit callback-only L/R guarantee. | Working |
| L/R observation | `crates/daw-engine/src/engine.rs`, `crates/daw-engine/src/bin/daw-audio-probe.rs` | Add allocation-free lifetime per-channel peak atomics and use them in the opt-in probe, so fast software PCM cannot hide one half between polls. | Working |
| Mono guard | `crates/daw-engine/src/bin/daw-audio-probe.rs` | Reject `--lr-test` when the opened output has fewer than two channels instead of treating folded mono telemetry as separated L/R. | Working |
| Documentation | `docs/AUDIO_ENGINE.md` | Explain the lifetime-max observation and its limits. | Working |

No automatic Pulse fallback, buffer increase, server/global audio change, project-format change, plugin change, or physical-device action was made.

## 2. Current state and real screenshots

The compiled GUI was launched under private X11/Xvfb profiles. Settings captures:

- `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/owner-sequence-2026-12-18/evidence/01/gui-followup-20261218T0810Z/settings-window.png` — requested PulseAudio failed and the UI showed ALSA fallback plus the Pulse error.
- `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/owner-sequence-2026-12-18/evidence/01/gui-followup-20261218T0815Z/settings-server-managed.png` — diagnostic server-managed override still showed the same private GUI fallback; this does not establish a usable UI fallback.

Design rubric for the existing Audio Settings surface: honest data 2/2; route/request distinction 2/2; shallow navigation 2/2; palette/contrast 2/2; plain actionable error 1/2; type/case consistency 1/2; low-cost geometry 2/2; no fabricated signal state 2/2. Total 14/16 (87.5%). The score covers the captured existing panel; no new visible control was added.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Focused telemetry | `rusty-cargo +1.97.0 test --locked -p daw-engine stereo_peaks_follow_each_channel` | 1 passed / 0 failed |
| Focused probe | `rusty-cargo +1.97.0 test --locked -p daw-engine --bin daw-audio-probe lr_test` | 2 passed / 0 failed, including mono rejection |
| Private reference | Same-rate float32 `paplay` on private Pulse null sink at 44.1/48 kHz, including `--latency-msec` 5/20/50 | completed; no physical-audio claim |
| Private fixed Pulse | Rusty `--lr-test` at 44.1/48 kHz | failed L/R right half; requested fixed mode; callback/backend facts recorded |
| Private server-managed Pulse | `RUSTIE_PULSE_DEFAULT_BUFFER=1` at 44.1/48 kHz | both generated halves; backend buffer about 882/960 frames and ~5.92 s nominal output for 2 s wall run |
| Private ALSA | `--lr-test 44100 alsa` on null PCM | both generated halves; 128..=128 callbacks |
| GUI | release `daw-ui`, private X11/Xvfb, Settings click | launched and captured; no pointer/keyboard transport-cycle claim |
| Full contract gates | `evidence/01/run-final2-gates-0832.sh` | fmt, strict Clippy, workspace 1,835 passed / 0 failed / 52 ignored, release `rt_no_alloc` 78 passed / 0 failed / 1 ignored, release UI build, scripts 25, licence, notices and diff all passed |

The probe proves callback-generated channel separation and callback delivery. It does not prove speaker routing, server-monitor capture, audible output, or physical latency.

## 4. Known issues and honest limitations

- The private Pulse 17 fixed-buffer path still stalls or advances only the left half under CPAL 0.18 fixed-buffer parameters, while same-rate `paplay` completes and server-managed Rusty advances both halves with materially larger nominal buffering.
- `--lr-test` requires an opened stereo output; mono outputs are rejected as unavailable for channel separation.
- Evidence supports a CPAL/Pulse fixed-buffer interaction or private null-sink/server behavior. It does not prove a universal physical-device fault or a Rusty graph/channel fault.
- Automatic server-managed fallback was rejected because it changes the requested latency policy and would mask the fixed-buffer failure.
- Physical AIR 192|6 output, L/R speaker separation, clicks, audible onset, round-trip latency, standalone JACK, native PipeWire runtime and owner listening remain unverified.
- The private GUI server profile emitted Pulse protocol errors and the app accurately showed a Pulse failure plus ALSA fallback; the server-managed environment is diagnostic only.

## 5. What remains: next priorities

1. Owner/integration: merge through normal protections, install from clean merged main, and repeat the AIR output/L/R/listening check with requested/effective settings.
2. If Pulse fixed mode is still a physical issue, compare the installed CPAL/Pulse path with a known-good reference on the AIR at the same format and capture server/client details before any fallback decision.
3. Keep the low-level probe opt-in; use its route/buffer/callback facts to separate callback evidence from speaker evidence.

## 6. Git state and deliverables

- Branch and HEAD: `launch/ux18-01-audio`; combined base merge `0948a45cb5ed83c0a0495a2625d653060a9fbc40`, mono repair source `4caadef8315c4fa94fe342ad0b48c2c35aef3b4b`; report/docs commit follows this source commit.
- Committed: Source yes (`4caadef`). Pushed: not yet at report creation.
- Changed files: `AGENTS.md`, `crates/daw-engine/src/engine.rs`, `crates/daw-engine/src/bin/daw-audio-probe.rs`, `docs/AUDIO_ENGINE.md`, this report.
- Evidence: `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/owner-sequence-2026-12-18/evidence/01/` including `pulse-followup-20261218T0758Z/`, `probe-output-0824/`, and GUI captures above.
- No credentials, personal media, private recordings, or global-service logs were added.

## 7. Next-agent handoff

Read `01-audio.md`, `ROUTES.md`, this report, and the final follow-up gate summary. Reproduce with the private scripts/logs under `evidence/01/pulse-followup-20261218T0758Z/`. Treat `paplay` completion, Rusty fixed-mode callback/L/R failure, and server-managed high nominal buffer as separate observations. Do not call the L/R probe audible or physical evidence. After the final candidate is pushed, commission exactly one independent read-only review with `tools/review.py 01 196`, repair any findings, and verify exact-head CI before `REVIEWED_CI`.
