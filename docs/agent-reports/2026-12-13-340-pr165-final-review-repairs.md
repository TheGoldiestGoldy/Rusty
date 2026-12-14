# Launch 340 · PR #165 random-layer and template repairs

> **Scope:** The remaining review findings on `7ee98a430b27670aa1e2af084c8f3056f9935688` and the same repair-warning path in session recovery.
> **Writer:** Owner-authorized GPT-6.2 Sol session, 13 December 2026.

## 1. What changed

| File | Change |
| --- | --- |
| `crates/daw-engine/src/graph.rs` | Stop and Seek now restart the instrument's performance sequence after controller delivery. SFZ processing may advance its RNG on CC64, so that draw must occur before reseeding. The existing note release, controller dispatch and effects reset still run; a full instrument reset is not used. |
| `crates/daw-engine/tests/rt_no_alloc.rs` | Real SFZ `lorand`/`hirand` layers produce distinct PCM through the native automation wrapper. The engine callback must reproduce the first hit bit-for-bit after Stop, Seek and an Arrangement seek without allocating or freeing memory. |
| `crates/daw-ui/src/studio_persistence.rs`, `crates/daw-ui/src/studio.rs` | A successful template instance surfaces the repair warning through the existing footer and retains any media error from project installation. A failed instance still returns its original error. Session recovery uses the load outcome before repair warnings are displayed, so repaired autosaves still require Save As and live-session copies retain read-only protection. |
| `crates/daw-ui/src/studio_backup_tests.rs` | A damaged saved template drops the bad zone in the clone, shows the exact track/range warning alongside a decode failure, still refuses a missing source, and preserves the original template bytes. Damaged autosave and live-session fixtures exercise Save As, read-only and existing lock protection. |

Both `AutomatedInstrument` and `Trimmed` already forwarded `reset_performance` at the starting head. The existing wrapped SAMPLER regression was retained.

## 2. Current state and screenshots

The only visible behavior change is delivery of the existing repair text through the existing footer. There is no new presentation or copy. The template fixture tests the same `Studio::instantiate_template` entry point as File → New from Template. Physical listening and the owner's sampler gestures remain pending.

## 3. Verification

Focused checks used the plan's shared `rusty-cargo` wrapper with Rust 1.97.0:

- `test --locked -p daw-engine --lib --test rt_no_alloc stop_and_seek`: the existing wrapped round-robin test and the SFZ callback regression passed on the repair. Restoring the original controller order failed the SFZ regression at the first note after Stop. Temporarily removing only the automation wrapper's forwarder, with the corrected order, failed both tests. Both mutations were restored.
- `xvfb-run -a -e /dev/stderr … test --locked -p daw-ui a_template_shows_sampler_repairs_alongside_media_errors`: failed before the template repair because only the decode error was shown; passed after it.
- `xvfb-run -a -e /dev/stderr … test --locked -p daw-ui studio::backup_tests`: confirmed that an autosave was left as the save target and a live session was not marked read-only when a repair warning was present before the load-result change. The two regressions are included in the exact-head gates.
- The final revision, exact-head gate results, screenshot if captured, CI and review disposition are recorded in the numbered 340 handoff and evidence ledger. The local gate logs are in `/tmp/opencode/rusty-340-pr165.sLFCakbZ/`.

The allocation guard covers the engine callback body. No audio backend latency, physical output or listening was measured.

## 4. Known limitations

Sampler warp (slice 6) is still open pending the owner's architecture decision. The owner drag-five-notes and slice-a-break listening checks remain open, as does 250's physical listening gate.

## 5. Next action

Require current combined-tree evidence, green exact-head CI and a fresh independent review before merging [PR #165](https://github.com/TheGoldiestGoldy/Rusty/pull/165). A successful Gitar check is not review approval.

## 6. Git and evidence

The existing branch is `launch/340-sampler-zones` in `/home/johnny/Projects/Rustie-wt/340-sampler-zones`. Remote `main` at `c355e82ce14a8a4e624191b00f0dd89acfac9541` integrated cleanly as `c541e73b2b870aa789f3936b9406983a4b0c3180`. No dependency or schema changes. The test data is synthetic; source and test changes contain no user media.

## 7. Handoff

Read `manual-launch/340-deliver-multi-zone-sampler-editing.md` in the launch plan for the exact revision and ownership state. Keep slice 6 and physical checks open. No overlapping 400-D writer was dispatched.
