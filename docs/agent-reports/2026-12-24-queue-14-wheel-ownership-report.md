# Rusty Agent Report: 2026-12-24 / Queue 14 — Make wheel controls and BPM consistent

> **Status:** Implemented scoped shared-control ownership follow-up to merged #299. Local current-base focused and affected-suite verification; hosted and owner acceptance remain open.
> **Workspace:** Isolated checkout of `03829e5329ccc3ce2693deec827aabb6a718822d`; exact tested local source checkpoint `f167d8d2233cb440ddc2c355bfd9a426e75f14e8`.
> **Agent and date:** Codex, 2026-12-24 UTC.

## 1. What I implemented

The full private Queue 14 acceptance brief is unavailable. The merged #299 implements opening BPM wheel preview. Independent current-main audit found `eg_wheel_nudge_by` consumed the aggregate raw scroll over a hovered control, including Ctrl/Cmd wheel which egui also classified as zoom.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Shared wheel ownership | `crates/daw-ui/src/ember_grid.rs` | Classify actual wheel events using their event modifiers and configured egui unit/axis conversion. Ordinary/Shift edits remain per-event, consumed once per pass; reserved zoom raw and its independent accumulator remain. When an earlier widget changed the raw vector, use the old ordinary remaining-raw behavior or leave mixed/zoom residue untouched instead of resurrecting events. | Working, tests |
| Regression matrix | `crates/daw-ui/src/studio_ember_grid_tests.rs` | Actual rendered egui knob/fader frames with ordinary, fine, Ctrl/Cmd, event/frame mismatch, mixed Shift/zoom, earlier clear/partial consumption, bounds and sibling isolation; actual Mixer track ids/reorder/point wheel and master fine wheel. | Working, tests |
| User-visible behavior | `CHANGELOG.md` | Explain zoom ownership. | Documented |

## 2. Current state and real screenshots

Actual compiled egui test frames drive existing shared controls and the real Mixer, not mocked arithmetic. The mixer test observes track ids 41/73 and master before/after wheel and reorder. No native desktop screenshot, physical wheel/playback listening or installation occurred.

## 3. Verification

| Check | Exact procedure | Observed result |
| --- | --- | --- |
| Test-first | Shared-control egui test at `dbe50143` | Ctrl and Cmd each recognized zoom factor 1.2107315, but knob 0.50→0.56 or fader 0.60→0.69, raw swallowed. Event Ctrl with frame modifiers NONE also changed the knob. Plain/Shift/bounds control passed. |
| First repair | `cargo test --offline --locked -p daw-ui ember_grid_tests -- --nocapture --test-threads=1` on `dbe50143`, then port to `03829e5` | 18/0 originally, 19/0 on integrated current-base including actual Mixer track/master identity. |
| Compatibility review red | Earlier-consumer egui test on local `b99b818d` | Ordinary consumed resurrected knob +0.06/fader +0.09; partial 40-point residue applied three notches instead of one; mixed consumed resurrected fine +0.015/+0.0225 and zoom raw [0,-120]. Pure consumed zoom already remained intact. This is a compositional compatibility guard, not a proved separate current production route. |
| Final focused green | Same shared suite after compatibility repair, exact `f167d8d` source/test blobs | 20 passed, 0 failed. Both genuine mixed and consumed/partial cases pass. Mixer id41 line +0.03; Ctrl no edit; reordered id73 point-unit −0.03; Shift master +0.0075; other levels unchanged. |
| Affected UI suites | `cargo test --offline --locked -p daw-ui <filter> -- --test-threads=1` | 22 transport layout, 1 Ctrl arrangement zoom, 1 plug-in row gesture, 21 beat-FX, 33 STEP, 11 channel / 3 ignored, 65 piano; all passed. Including 20 focused: 174 passed, 0 failed, 3 ignored across these filters. |
| Non-test app | `cargo check --offline --locked -p daw-ui --bin daw-ui` | Passed. |
| Strict lint / formatting / layout / licence | `cargo clippy --offline --locked -p daw-ui --all-targets -- -D warnings`, pinned rustfmt, repo layout/licence, diff | Passed. |
| Native app / hosted / owner | Exact PR workflow and installed physical use | Pending; no new native release/physical test. |

## 4. Known issues and limitations

Only shared wheel ownership changes. Alt/held drag behavior preserved; BPM already guards recording/transport. Actual event and final frame modifiers may differ. If earlier consumption leaves an ambiguous mixed/zoom residue, do not replay events; ordinary partial raw follows prior behavior. No broad graph, history, startup, search, pitch-row or device-discovery changes. No full private brief claim, physical wheel/playback, matched installation or fresh real plug-in state replay; the existing prior wheel persistence report and Q12 search/worker evidence are separate. Q07 vertical pitch zoom remains separate. At local verification `13448c3d8a3094aff84bb124416da1f647bd99c5` was chart-only after tested base. Latest integration base `9d7dd8966c3afd50864911b1b7b9f5c80a6419be` adds Q03/Q12/Q15 independently; no Q14 source/test path overlap, changelog entries preserved. Combined exact hosted checks required.

## 5. What remains: next priorities

- Exact hosted Rust/DevSkim and independent review, then ordinary merge readiness.
- Owner checks Ctrl/Cmd vs ordinary/Shift, trackpad point input, mixer/device bounds/reset/recall, card discovery and audio on matched installed build.

## 6. Git state and deliverables

Local scoped source/test checkpoint `f167d8d2233cb440ddc2c355bfd9a426e75f14e8`, +454/−6 source/test only. Separate dated report and changelog included. No project schema, dependencies, media, private paths or credentials in the new patch. No external publication or merge at time of local verification.

## 7. Next-agent handoff

Read this report and #299 tempo report. Preserve the actual consumed/partial and mixed event regression matrix alongside the real Mixer identity case. Re-run shared and affected suites on changes to `ember_grid.rs`; do not recreate external-owner Q07, Q11, Q12 or startup work. Do not equate headless egui frame proof with owner acceptance.
