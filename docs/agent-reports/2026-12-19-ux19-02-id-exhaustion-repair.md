# Rustie Agent Report: 2026-12-19 / UX19-02 ID-exhaustion review repair

> **Status:** Tested repair candidate; returned to supervisor for independent recheck and hosted CI on PR #211. Not merged, installed or independently approved.
> **Workspace:** `/home/johnny/.codex/worktrees/ux19-02/Rustie` (attached checkout, branch `codex/ux19-02`)
> **Agent and date:** OpenCode session `ses_d7099fe00ffeKadTKI2Z6thQ1r` (opencode-go `deepseek-v4.1-flash`), 19 December 2026 UTC. Subscription only; usage/reset counters not exposed (unknown). No owner messages, reviewer launch, self-approval, thread resolution, merge, installation or chart edits.

## 1. What I implemented

Narrow repair of the independent review finding on PR #211 head `31bff9660f3eb972bd170f0ac06b82e229b0f1d3` (`ux19-02/independent-review-20261219-1852.md`, P2 `crates/daw-ui/src/studio_midi_lane_clips.rs:484`): one-bar MIDI clip creation lacked an explicit checked ID preflight. Only two owned source/test files changed; `studio_views.rs`, `studio_clip_management.rs`, `studio.rs`, `studio_piano.rs`, `studio_first_song_tests.rs`, the 360 hunk and all reserved/other writer files were not touched.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| One-bar creation preflight | `crates/daw-ui/src/studio_midi_lane_clips.rs` | `create_midi_clip_from_lane` now checks `self.next_id.checked_add(1)` before calling inherited `create_empty_midi_clip_at`, setting `"no clip ids available"` and returning false without invoking the inherited increment. It also mirrors the drag path's preflight order/messages for frozen track (`unfreeze '…' before editing its arrangement clips`), clip limit (`maximum 4096 clips`) and exhausted IDs before the inherited call. | Working |
| Stale refusal cleanup | `crates/daw-ui/src/studio_midi_lane_clips.rs` | `clear_midi_lane_creation_error` now clears `"no clip ids available"` when a later valid one-bar or drag creation succeeds, so recovery leaves no stale error. | Working |
| Failing-first regressions | `crates/daw-ui/src/studio_midi_lane_clip_tests.rs` | Four new tests cover direct wrapper, UI double-click, right-click menu, Ctrl+I and drag at `next_id = u64::MAX`; verify no panic/wrap, no insertion/project mutation, no dirty/history change, no selection change (seeded existing clip), no deferred/late seek, consistent `"no clip ids available"` refusal; then verify the final safe allocation at `next_id = u64::MAX - 1` succeeds (id `u64::MAX - 1`, counter becomes `u64::MAX`, error cleared, one undo step when observed) and a following attempt refuses again. | Working (16/16 focused tests pass) |
| Scoped report | `docs/agent-reports/2026-12-19-ux19-02-id-exhaustion-repair.md` | This report; prior `docs/agent-reports/2026-12-19-ux19-02-midi-clips.md` and old evidence untouched. | Complete |

### Failing-first finding (honest)

On inherited helper `31bff96` with only the added regressions, all four new tests failed on the same real user-facing defect: after a refused creation at `u64::MAX`, setting `next_id` to `u64::MAX - 1` and creating through the wrapper, double-click, menu, Ctrl+I or drag succeeded, but `studio.error` stayed `Some("no clip ids available")` (log `ux19-02/repair-evidence/old-code-exact-regressions.log`).

The independent review's stated panic/wrap at `u64::MAX` did **not** reproduce on `31bff96`: the inherited `create_empty_midi_clip_at` already calls `can_add_arrangement_clips(1)`, which checks `self.next_id.checked_add(1)` (`studio_clip_management.rs:880`), and the existing `first_song_tests::one_bar_creation_rejects_exhausted_ids` passes. Refusal state assertions in the new tests (no panic/wrap/mutation/dirty/history/selection/late seek) passed on the old code as well. The repair still adds the requested explicit checked preflight in the owned wrapper before calling the inherited creator, preserving the drag path and matching its refusal message/order, and fixes the stale refusal exposed by the regressions.

## 2. Current state and real screenshots

No UI layout or visual behavior changed in this repair, so no new screenshots were generated; the original candidate screenshots and baseline/candidate proof remain intact under `master-plan-75-2026-12-10/master-plan-75-2026-12-19/ux19-02/{baseline-old,candidate-smoke,evidence,05-fixture}/`. The observable new evidence is test/check logs under `master-plan-75-2026-12-10/master-plan-75-2026-12-19/ux19-02/repair-evidence/` (indexed in its `README.md`).

## 3. Verification

Tested source commit: `0b8ccf767219a93639a7219464fea432839c3cd2`, tree `1f09febbd4dbb8cbaa65f2fd67516e2ecc72a350` (docs-only report commit follows). All Cargo commands used `master-plan-75-2026-12-10/master-plan-75-2026-12-19/ux19-02-budget-cargo` under the single shared build lock (Rust 1.97.0, `CARGO_INCREMENTAL=0`, shared target, pre/post storage guard, 58 GB pre-build stop with 2 GB peak allowance), with `RUST_MIN_STACK=16777216`, isolated null ALSA/private XDG env and `xvfb-run` for the workspace gate.

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Failing-first old helper | `ux19-02-budget-cargo +1.97.0 test -p daw-ui --locked -- exhausted_ids` with inherited `31bff96` helper + final tests | Expected failure: 4 new tests failed at stale error `Some("no clip ids available")` after safe allocation; existing `one_bar_creation_rejects_exhausted_ids` passed (`old-code-exact-regressions.log`) |
| Focused exhausted IDs | same filter on fixed candidate | **5 passed / 0 failed** (4 new + existing first-song test; `fixed-exhausted-tests.log`) |
| Focused lane tests | `... test -p daw-ui --locked -- midi_lane_clip_tests` | **16 passed / 0 failed** (`focused-midi_lane_clip_tests.log`) |
| First-song tests | `... test -p daw-ui --locked -- first_song_tests` | **40 passed / 0 failed** (`focused-first_song_tests.log`) |
| Track lane context tests | `... test -p daw-ui --locked -- track_lane_context_tests` | **35 passed / 0 failed** (`focused-track_lane_context_tests.log`) |
| Rust format | `... +1.97.0 fmt --all -- --check` (included files also `rustfmt --edition 2024 --check`) | Exit 0 (`fmt-check.log`; rustfmt check on both included files OK) |
| Strict Clippy | `... +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Exit 0 (`clippy-workspace.log`) |
| Workspace tests | `xvfb-run -a -e xvfb-errors.log ... +1.97.0 test --workspace --locked` | Exit 0: **39 binaries, 1,952 passed / 0 failed / 52 ignored**; `daw-ui` 919 passed / 35 ignored (`gate-workspace.log`; old baseline 1,948/52, delta +4 new tests) |
| Release RT allocation | `... +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | **78 passed / 0 failed / 1 ignored** (`gate-rt.log`; no RT/audio code touched) |
| Scripts | `python3 -m unittest discover -s scripts/tests -v` | **25 tests OK** (`gate-scripts.log`) |
| Licence | `python3 scripts/check-license-compliance.py` | Passed: `compliance check passed: Rust SPDX headers, content provenance, release files` (`gate-license.log`) |
| Notices | `python3 scripts/generate-third-party-notices.py --check` | Exit 0 (`gate-notices.log`) |
| Diff check | `git diff --check` | Exit 0 (`gate-diff.log`) |
| Release UI build | `... +1.97.0 build --release -p daw-ui --locked` | Exit 0 (`gate-release.log`) |
| App launch/UI / audio / physical | No new app launch or physical check performed for this logic-only repair | Not tested; original candidate proof intact |
| Storage | `storage-guard.py --check` before/after gates; budget wrapper per Cargo call | 57.48 GB before / 57.60 GB after of 60 GB hard stop; 58 GB pre-build wrapper stop never triggered; no cleanup/removal (`storage-before-gates.log`, `storage-after-gates.log`) |

## 4. Known issues and honest limitations

- **300 ms double-click caveat remains:** the preserved UX18-02 timing contract still uses the 0.3 s / 6 px window; clicks separated by 380 ms still seek instead of creating a clip. Not changed here.
- **Double-click first-click selection:** in the existing `studio_views.rs` click flow (reserved/not edited), the first click of a double-click on an empty MIDI lane is an ordinary empty-lane click that deselects the previous clip before the second click is classified as creation. The direct wrapper refusal test and the menu/Ctrl+I/drag refusal tests seed and verify preservation of an existing selected clip; the UI double-click refusal test starts from no selection so selection remains unchanged across the refused gesture. Fixing first-click deselection deferral would require a reserved `studio_views.rs` hunk.
- **Inherited creator guard:** the inherited `create_empty_midi_clip_at` already rejected `u64::MAX` via `can_add_arrangement_clips(1)`; the explicit preflight now sits in the owned wrapper before the inherited call as requested, and the inherited guard remains intact.
- **Independent review gate remains open:** Codex reviewer quota was exhausted; this worker did not launch, retry, rotate providers for, or bypass independent review. Supervisor-managed independent read-only recheck and hosted CI on the new head remain mandatory.
- **Real compositor/physical limitations:** no physical desktop, real compositor, physical mouse/keyboard, hardware audio or listening was available or claimed; candidate screenshots from the prior proof are private Xvfb/XTest synthetic captures only.
- **Hosted CI:** existing checks on the previous head `31bff96` passed; checks for this new head must be monitored by the supervisor after normal push. No force push, other branch, approval, reviewer thread resolution, merge, installation, chart edit or successor dispatch performed.

## 5. What remains: next priorities

1. Supervisor: verify PR #211 new head and clean worktree, commission the one fresh independent read-only recheck on the repaired source (including the scoped review finding and the honest stale-error failing-first finding), monitor hosted CI on the pushed head, and reconcile newer main if required before integration.
2. Integration: preserve the 300 ms timing contract unless owner input confirms slow double-click beyond it; consider a separate `studio_views.rs` follow-up to defer empty-lane deselect until the pending-seek window resolves, only after the current file reservation is free.
3. Owner acceptance on installed pair (new track, saved empty lane, populated gap, collapsed panel, drag preview, right-click menu, Ctrl+I, resize/notes/save/reopen) and physical listening remain open; no install performed by this writer.

## 6. Git state and deliverables

- **Branch / base:** `codex/ux19-02`; base `a25ab6548b3c31e1e625335c1f4ef97d5af6ac6f`; PR #211 (open draft).
- **Tested source commit:** `0b8ccf767219a93639a7219464fea432839c3cd2`, tree `1f09febbd4dbb8cbaa65f2fd67516e2ecc72a350`; this report is committed on top as a docs-only commit. Final pushed head/tree and next action are recorded in `ux19-02/HANDOFF.md` and the composition card.
- **Changed/untracked (scoped only):** `crates/daw-ui/src/studio_midi_lane_clips.rs`, `crates/daw-ui/src/studio_midi_lane_clip_tests.rs`, this report. No reserved or other writer files; no new dependencies/Cargo.lock changes.
- **Evidence artifacts:** `master-plan-75-2026-12-10/master-plan-75-2026-12-19/ux19-02/repair-evidence/` (`README.md`, `pickup.log`, failing-first and fixed focused logs, gate logs, storage logs); earlier `ux19-02/` evidence folders untouched.
- **Secret/privacy check:** no secrets/personal data added; private disposable profile env only; no user projects or live app touched.
- **Committed/pushed:** source+tests and report committed on `codex/ux19-02`, ordinary push to existing PR #211; no force, no other branch.

## 7. Next-agent handoff

Read `ux19-02/HANDOFF.md`, `ux19-02/independent-review-20261219-1852.md`, `ux19-02/repair-request.txt`, this report and `ux19-02/repair-evidence/README.md`; verify pushed PR #211 head and CI; run supervisor-managed independent read-only recheck; do not merge/install without separate authorization. Reproduce old failure with `old-code-exact-regressions.log` and new pass with `focused-midi_lane_clip_tests.log`. Do not touch reserved `studio_views.rs`, `studio_clip_management.rs`, `studio.rs`, `studio_piano.rs`, `studio_first_song_tests.rs` or other writers' worktrees/PRs.
