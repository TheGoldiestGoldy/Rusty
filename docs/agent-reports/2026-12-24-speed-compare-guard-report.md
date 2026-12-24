# Rustie Agent Report: 24 December 2026 / speed comparison guard

> **Status:** Implemented. CI result of the workflow change not yet observed.
> **Workspace:** `Rusty-wt/fix-speed`
> **Agent and date:** Claude Sonnet 5.6, 24 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Speed check | `scripts/compare-speed.py` | Fails when nothing was compared although the base has benchmarks | Working in tests |
| Workflow | `.github/workflows/speed-and-coverage.yml` | Warns when the base's own benchmark is used; tells the script the base has benchmarks; cancels runs in progress only for pull requests | Not tested locally |
| Tests | `scripts/tests/test_compare_speed.py` | Three new tests. The crashing-base test now keeps a second program that is compared | Working |

## 2. Current state and real screenshots

No interface change.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Script tests before the fix | `python3 -m unittest discover -s scripts/tests -p test_compare_speed.py` | 3 of 13 failed |
| Script tests after | `python3 -m unittest discover -s scripts/tests` | 65 passed |
| Source layout | `python3 scripts/check-source-layout.py` | Passed |
| Licence check | `python3 scripts/check-license-compliance.py` | Passed |
| Cargo format, Clippy, tests, release | No Rust change | Not run |
| App launch, audio | Not relevant | Not tested |

## 4. Known issues and limitations

- The workflow steps run only in CI.
- On `main`, GitHub still drops an older pending run of the same group when a newer one is queued.

## 5. What remains: next priorities

P1: independent review, then read the speed job's log on the pull request.

## 6. Git state and deliverables

- Branch: `claude/speed-compare-guard`, one commit on `main` at 56db5c4.
- Committed and pushed with this report. Draft pull request.
- Privacy checks: read the diff; no secrets or private paths.

## 7. Next-agent handoff

Review the workflow's flags file and the two warnings.
