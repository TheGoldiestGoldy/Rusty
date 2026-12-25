# Rustie Agent Report: 25 December 2026 / limits only go down

> **Status:** Implemented. The new CI step has not yet run against a base that contains the checker.
> **Workspace:** `Rusty-wt/limit-guard`
> **Agent and date:** Claude Code, 25 December 2026 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Check | `scripts/check-limits.py` | Fails when a limit in the source layout check is higher than on the base commit, or cannot be read as one literal | Working |
| Tests | `scripts/tests/test_check_limits.py` | Lower, equal, raised, new and unreadable limits | Working |
| CI | `.github/workflows/ci.yml` | Pull request step; the `limits-approved` label skips it | Not run before push |
| Rule | `AGENTS.md` | Says only the owner adds the label | Done |

## 2. Current state and real screenshots

No interface change. The check prints `No limit was raised.` against `origin/main`.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Script tests | `python3 -m unittest discover -s scripts/tests` | 84 passed |
| Layout | `python3 scripts/check-source-layout.py` | Passed |
| Licences | `python3 scripts/check-license-compliance.py` | Passed |
| Rust | not run | No Rust source changed |
| App launch/UI | not applicable | Not tested |

## 4. Known issues and limitations

- A pull request can still edit the workflow and remove the step, or change the layout check's logic instead of its numbers. Review has to catch that.
- Agents use the owner's GitHub account, so nothing technical stops one from adding the label. It is a written rule.
- Renaming a long file counts as a new limit and needs the label.

## 5. What remains: next priorities

P2: none needed for this scope.

## 6. Git state and deliverables

- Branch: `claude/limit-guard`. Pushed as a draft pull request.
- Changed files: the four above and this report.
- Secret/privacy checks: the diff was read; it holds no private paths or tokens.

## 7. Next-agent handoff

Lowering a limit needs nothing extra. To raise one, ask the owner.
