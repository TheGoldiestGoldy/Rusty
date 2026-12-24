# Rusty Agent Report: 2026-12-24 / Queue 03 buffer selection and calibration identity

> **Status:** Focused safe-setting and calibration-identity follow-up; stream-open transaction and hardware remain separate.
> **Workspace:** Original exact main `dbe5014313733f559f635b3b52742c9b57df0d65`; ported to `03829e5329ccc3ce2693deec827aabb6a718822d` after #308. All Q03 source/test and audio documentation blobs were unchanged; both changelog entries retained.
> **Agent and date:** Codex, 24 December 2026 UTC

## 1. What I implemented

Queue 03 (Explain real latency and apply buffers safely) follows #295's readout provenance. The full private brief is unavailable. The actual Settings buffer path changed its in-memory value and tore down an open stream even when the preference write failed. A stopped buffer change also left the warm-up flag set, so a parked output disappeared until Play. In native PipeWire mode, merely painting either buffer panel implicitly selected fixed quantum. A recording offset keyed only by the saved size could cross a known changed ALSA period or PipeWire mode/quantum.

| Area | Exact files | Change |
| --- | --- | --- |
| Settings transaction boundary | `studio_audio_health.rs` | Commit preference atomically first; failed persistence leaves old buffer, driver's ownership, clock generation, calibration state and queued intent untouched. Existing take and calibration-job refusal remains. A stopped idle route requests the usual fresh warm-up, without changing active transport startup. Status says request/block rather than claiming an accepted device period and does not replace a distinct restart/cancellation explanation. |
| Explicit selection | `studio_audio_health.rs`, `studio_settings.rs` | Both panels apply only after explicit picker choice; native PipeWire server-managed label remains clickable, and choosing the current size explicitly enables fixed mode. No passive mode change. |
| Recording offset | `studio_input_calibration.rs` | Qualify every known negotiated ALSA period (including exact). Old unqualified entries remain stored but cannot prove they were measured at this known period. Native PipeWire keys distinguish actual quantum and fixed/server-managed mode; unknown quantum produces no key. Existing Pulse/JACK key semantics stay unchanged. Display no-current-offset/unknown-route guidance and preserve deliberate measurement/manual entry. |

## 2. Current state and real screenshots

The new UI tests paint both actual egui buffer entry points and use pointer events to open/select the current row. Other tests open private null ALSA, inspect real driver/clock identity, and inject exact backend-reported period/mode records. No actual desktop screenshot, physical AIR interface, native PipeWire server, owner listening or measured loopback was available. No user project or real sound settings changed.

## 3. Verification

- Exact test-first `dbe50143` with only behavior-neutral preference-path injection: three intended default-feature failures. Failed preference write changed 128→256; stopped set then warm did not reopen a stream; known ALSA exact and rounded periods produced identical keys. All reproduced in private null ALSA/temporary HOME. No production fix yet.
- Native feature exact pre-fix: actual hardware-panel passive paint failed because server-managed quantum switched to fixed; actual Settings > Audio opening failed for the same reason. Both tests executed with signed Debian PipeWire 1.4.2 and Clang 19 resource headers in a private SDK, no real PipeWire device/server. This is a true native-feature build, not a feature spoof.
- Repaired native-feature focused suite: **65 passed, 0 failed, 1 ignored** (28 audio-health, 7 calibration, 24 Settings plus six existing active-take, deferred reopen, driverless-recording and acquired-offset checks). The real pointer same-size selection applies fixed exactly once, passive paint does not apply, old period records remain intact, and unmatched calibration guidance renders. The one ignored test is the pre-existing settings timing benchmark.
- Repaired default-feature focused suite: **63 passed, 0 failed, 1 ignored** (27 audio-health, 7 calibration, 23 Settings plus the same six guards). Non-test production `cargo check --offline --locked -p daw-ui --bin daw-ui` passed. Pinned formatting, source layout, license/provenance and diff checks passed. Old-base strict lint was interrupted under concurrent memory pressure rather than repeated after the base advanced; post-#308 integrated checks remain pending.
- Full hosted exact-head CI and independent review remain open.

## 4. Known issues and limitations

This does not implement transactional rollback after a backend rejects the new buffer or a deferred active graph cannot reopen. The new preference is committed before driver teardown; only failed persistence is rollback-safe. The stopped warm-up is best-effort. The existing active restart/deferred publication logic is unchanged because active Claude #308 owns shared Play/media/plug-in startup admission. A future transaction must preserve Stop/Play, recording and superseding output/rate changes, not blindly restore stale intent. Unknown ALSA period behavior remains legacy/explicit-confirmation; no automatic use of an ambiguous old key for a known period. Physical AIR/bridge/round-trip and native PipeWire quantum changes still need real route tests. A changed identity is not a measured recalibration. Do not mark the whole brief engineering-ready or owner-accepted from this subset.

## 5. Next priorities

- Exact current-head hosted checks, independent review, and safe merge when authorized.
- Once #308 hands off, test-first actual stream-open failure/rollback across active/stopped and superseding changes. Keep queued capture and active recording guards. No duplicate Claude work.
- Matched installed app/worker and owner physical AIR loopback/bridge/device timing at intended period and rate; confirm or measure applicable input correction.

## 6. Git state and deliverables

Separate scoped Queue 03 follow-up. No source changes in the active decoder/startup or engine graph branches. No schema, dependency, generated audio, project, secret or private filesystem path added to the repository. No merge or install performed.

## 7. Next-agent handoff

Keep ordinary request vs backend period vs callback distinct. Preserve old calibration records and never silently reinterpret legacy offsets as a known period. Keep exact feature regressions, private null ALSA stream identity checks and existing active-take/deferred-restart guards. A backend stream-open transaction is still an explicit prerequisite before the complete safe-buffer engineering scope is closed.
