# Rustie Agent Report: 2026-12-19 / 400-D SFZ review repair

> **Status:** repair implemented and tested; hosted CI and independent review pending (supervisor commissions review).
> **Workspace:** `/home/johnny/.codex/worktrees/rusty75-400d/Rustie` (branch `opencode/400d-sfz-review-repair`, base `14329d562b85f4c0aff6f44a795413c5a35db71a` current main, implementation commit `1c953b1174d39d247ecb9863c4de17cb6e0e3ab6`; original repair commits `a1e140c`/`7a53fc1` preserved on `launch/400d-sfz-compat`)
> **Agent and date:** OpenCode Go, DeepSeek V4.1 Flash 1214, 19 December 2026 (Lisbon)

## 1. What I implemented

Repair of the three findings in `400d/independent-review-20261219-1826.md` for PR #208, reconciled onto current main for a new follow-up draft PR after #208 merged the old slice-1 head. No UI, dependency, saved-format or schema change.

| Finding | Exact files | Change | Status |
| --- | --- | --- | --- |
| P1 controller defaults lost on Stop/Seek | `crates/daw-engine/src/multisample.rs` | `MultiSamplerInstrument::reset_performance` now restores the loaded `set_ccN` controller state (and its CC7 volume, CC11 expression and pedal state) after the graph's rest-controller pass. `reset_controllers` still returns the transport to rest first; arrangement controller chase still overrides any controller lane it owns at the playhead. | Working |
| P1 inherited/repeated modulation appended | `crates/daw-core/src/sfz.rs` | `amplitude_onccN` and `pan_onccN` use `set_cc_modulation`, so a lower-scope or repeated declaration replaces the earlier amount for the same controller instead of adding a second modulation source. `loccN`/`hiccN` independent override behavior is covered by tests. | Working |
| P2 extended amplitude amounts clamped | `crates/daw-core/src/sfz.rs` | Removed the -100..100 clamp on `amplitude_onccN`/`pan_onccN`; finite extended values such as 200 are kept (non-finite values become 0). Amplitude stays multiplicative; additive pan is still clamped at the final pan target. Updated `docs/SFZ_COMPATIBILITY.md` and `CHANGELOG.md`. | Working |
| Regression tests | `crates/daw-core/src/sfz.rs`, `crates/daw-engine/src/multisample.rs`, `crates/daw-engine/tests/rt_no_alloc.rs` | Added parser inheritance/repeat and extended-amount tests; engine-level inherited-and-extended audio test; real engine transport Stop and Seek test with a `set_cc`-gated/modulated SFZ; arrangement controller-chase test; extended `reset_performance` in the allocation-free render test. | Working |
| Catalogue evidence refresh | `docs/catalogue/sfz-check-evidence.json`, `recorded-acceptance-v1.json`, `recorded-baseline-v1.json`, `docs/RECORDED_CATALOGUE_AUDIT.md`, `docs/catalogue/RECORDED_EXPANSION.md` | Rebuilt `rusty-sfz-check` at `1c953b1` on current main and reran all 379 catalogued patches with the unchanged phrase. Acceptance statuses unchanged; baseline ledger regenerated to fix pre-existing stale unsupported-opcode reasons from slice 1. | Evidence only |

## 2. Current state and screenshots

No UI changed, so there is no screenshot. The observed repair evidence is behavioral:

- Before repair, the parser test showed duplicates `[(1, 100), (74, 25), (1, 50), (1, 75), (1, 80)]` instead of the overriding `[(1, 80), (74, 25)]`, `amplitude_oncc1=200` parsed as `100`, and the transport test's Stop/Play peak was `0` where the restored `set_cc1=100` should play.
- After repair, the focused parser suite is 11/11 and the multisample suite is 15/15, including the real engine Stop, Seek, controller-chase and above-100 render assertions.
- Checker rerun at `1c953b1`: **371 ok / 8 failed** (same statuses); only two peaks changed (`karoryfer-bear-sax/Programs/3-duo-mono.sfz` 0.269 -> 0.239 and `4-duo-poly.sfz` 0.269 -> 0.229). Acceptance remains **290 candidate / 58 needs_review / 31 rejected**.

## 3. Verification

All Cargo commands used `master-plan-75-2026-12-19/420-cargo` (single shared build lock and storage guard) with `RUST_MIN_STACK=16777216` and toolchain `+1.97.0`. Focused red/green logs are under `/tmp/opencode/400d-*`.

| Check | Command | Result |
| --- | --- | --- |
| Red parser tests (before fix) | `420-cargo +1.97.0 test -p daw-core --lib sfz::tests --locked` | 11 run: 9 passed, 2 failed (duplicate append, 200 clamped to 100) |
| Red engine tests (before fix) | `420-cargo +1.97.0 test -p daw-engine --lib multisample::tests --locked` | 15 run: 12 passed, 3 failed (extended/inherited + transport Stop/Play peak 0) |
| Focused parser tests after fix | `420-cargo +1.97.0 test -p daw-core --lib sfz::tests --locked` | 11 passed / 0 failed |
| Focused multisample tests after fix | `420-cargo +1.97.0 test -p daw-engine --lib multisample::tests --locked` | 15 passed / 0 failed |
| Format | `420-cargo +1.97.0 fmt --all -- --check` | Passed |
| Workspace tests | `xvfb-run -a 420-cargo +1.97.0 test --workspace --locked` | **1947 passed / 0 failed / 52 ignored** across 39 binaries (current-main combined tree) |
| Strict Clippy | `420-cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Release allocation guard | `420-cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | **79 passed / 0 failed / 1 ignored** |
| Scripts | `python3 -m unittest discover -s scripts/tests` | 25 passed |
| Content tools | `python3 -I -m unittest discover -s tools/content -p 'test_*.py'` | 33 passed (0 failed) |
| Licence / notices | `python3 scripts/check-license-compliance.py`; `python3 scripts/generate-third-party-notices.py --check` | Passed |
| Diff hygiene | `git diff --check` | Clean |
| Checker rerun | `run_sfz_checks.py --bin ~/.cache/rusty-build/target/release/rusty-sfz-check --catalogue docs/catalogue/recorded-catalogue-v1.json --out ... --tool-revision a1e140c6d25de2d8e933673cac18ed5a89c566ff` | 379 patches: 371 ok / 8 failed; statuses unchanged |
| Acceptance / baseline / catalogue | `rusty_acceptance.py --check`; `rusty_baseline_ledger.py --check`; `rusty_catalogue.py --lock .../content-work/sources.lock.json --check` | acceptance matches; baseline up to date; catalogue matches |
| Physical audio / listening | not run (no device or listening access; not an app/UI change) | Not tested |

## 4. Known issues and honest limitations

- No patch or speaker output was listened to; checker non-silence and PCM peak assertions are not audible quality or D-RI6 qualification.
- Controller modulation is still applied at block boundaries without smoothing; `*_curveccN`, `*_smoothccN`, `*_stepccN` and other modulation targets remain unsupported and reported.
- The installed content has `pan_oncc10=200` (30 occurrences in 952 SFZ files) but no `amplitude_onccN > 100`. The upstream Salamander 200 case was not downloaded or added to the catalogue; the behavior is supported from sfizz semantics, not from an installed patch.
- `recorded-baseline-v1.json` had stale unsupported-opcode reasons from before slice 1; this repair regenerates it and content tests now pass. Acceptance statuses did not change.
- The branch remains based on `a5939ab8e21d` (origin/main has moved to `a25ab6548b3c` without touching this diff); no rebase was done.
- Owner merged PR #208 on the old head `9107890` at 18:52 UTC before this repair was pushed; no merge/install was performed by this writer. The repair was safely cherry-picked onto current main `14329d5` as branch `opencode/400d-sfz-review-repair` for a new follow-up draft PR. Independent review, hosted CI on the exact new head, merge, install and owner acceptance are not done by this writer and are not claimed.

## 5. What remains and recommended next priorities

1. Supervisor commissions one fresh independent read-only review of the follow-up draft PR at its exact pushed head; writer resolves any findings/rechecks then stops.
2. Verify hosted CI on the final head and reconcile with current main before integration (merge is supervisor/owner-gated, not this writer's action).
3. Next 400-D functional slices remain separate assignments: region `delay`, named velocity curves, then LFO/filter/modulation families; D-RI6 sweeps and listening remain separate owner gates.

## 6. Git and files

- Branch: `opencode/400d-sfz-review-repair` on current main `14329d562b85f4c0aff6f44a795413c5a35db71a`; follow-up draft PR URL is recorded in the handoff. Old branch `launch/400d-sfz-compat` and old PR #208 (merged old head `9107890`) are preserved as history.
- Implementation commit: `1c953b1174d39d247ecb9863c4de17cb6e0e3ab6` (source/tests/docs compatibility); original repair commits `a1e140c` and `7a53fc1` remain preserved on `launch/400d-sfz-compat`.
- This follow-up tree includes refreshed `docs/catalogue/sfz-check-evidence.json`, `recorded-acceptance-v1.json`, `recorded-baseline-v1.json`, `docs/RECORDED_CATALOGUE_AUDIT.md`, `docs/catalogue/RECORDED_EXPANSION.md`, and this report.
- No files were archived; storage guard at final check is recorded in the handoff and remained below the 60 GB hard stop.
- Committed: implementation and handoff commits. Pushed: recorded in the handoff after push. Reviewed/merged/installed: none.

## 7. Instructions for next agent

Keep the SFZ/sampler ownership boundary and preserve the red/green evidence. If production code changes again, rebuild `rusty-sfz-check` at that commit and rerun the catalogue checks; do not claim listening or D-RI6 from this report. The supervisor owns independent review, CI follow-through, merge and install.
