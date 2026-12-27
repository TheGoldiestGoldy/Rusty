# Rustie Agent Report: 27 December 2026 / Run the required checks side by side

> **Status:** Implemented. Hosted timing is not measured yet.
> **Workspace:** `Rusty-wt/ci-split`
> **Agent and date:** Claude Opus 5.6, 27 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Required check | `.github/workflows/ci.yml` | The one 30-minute job is now six jobs that run side by side. `check` waits for all of them and keeps the name that the ruleset on `main` requires. | Lint passed, hosted run pending |
| Guard | `scripts/check-ci-gate.rb` | Runs inside `check`. Fails when a job is missing from its `needs`, when a job hides its failure with `continue-on-error`, or when `check` could be skipped. | Working |
| Documentation | `.github/rulesets/README.md` | Says what `check` now means. | Working |

Every command of the old job is still there. Three run differently:

- The workspace tests are split into `daw-engine` and everything else. A workspace build turns on the engine's `test-gates` feature through `daw-ui`, so the engine job names it and keeps the engine built as before.
- The first stopped CLAP test skips `daw-engine`, because its test is in `daw-ui`.
- Clippy with native PipeWire runs in the Clippy job, where the dependencies are already checked.

## 2. Current state and real screenshots

No interface change. In the last green pull request run, the old job took about 24 minutes: 704 s of workspace tests, 354 s of PipeWire, 95 s for the allocation guard and 87 s of Clippy. In an audit of the last 100 runs, 17 took 28 minutes or more, against a limit of 30.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Workflow lint | `actionlint` 1.7.12 with the flags from the workflow | Passed |
| Pinned actions | `ruby scripts/check-action-pins.rb` | Passed |
| Gate guard | `ruby scripts/check-ci-gate.rb` | Passed |
| Gate guard, broken on purpose | Removed `clippy` from `needs` | Failed with the job's name, as intended |
| Gate expression | The `jq` filter with each possible result | Only `success` passes. `failure`, `cancelled` and `skipped` block. |
| Hosted run | GitHub Actions | Not run yet |
| Independent review | Private read-only review of `08e12e0` | Approved, three minor findings fixed after it |
| Same number of tests as before | Compare the hosted totals with the last run on `main`: 2,649 passed in the app job and 978 in the engine job | Not run yet |
| Rust tests, app and audio | No Rust source changed | Not applicable |

## 4. Known issues and limitations

- Each job installs its packages and compiles for itself, so a run uses more machine time in total. Standard runners are free for public repositories.
- There is still no dependency cache.

## 5. What remains: next priorities

- P1: compare the hosted test totals and times with the last run on `main` before merging.

## 6. Git state and deliverables

- Branch `claude/ci-split`, from `dee9c93`.
- Changed files: the three above and this report.
- Secret and privacy checks: read the diff. It has no secrets or private paths.

## 7. Next-agent handoff

Add each new job in `ci.yml` to the `needs` of `check`. Keep `if: always()` there: GitHub counts a skipped required check as passed.
