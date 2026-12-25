# Rustie Agent Report: 2026-12-25 / Studio ratchet

> **Status:** Implemented.
> **Workspace:** `Rusty-wt/studio-ratchet`
> **Agent and date:** Claude Sonnet 5.6, 25 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Layout check | `scripts/check-source-layout.py` | Fails if `Studio` has more than 266 fields or interface production code has more than 163 `self.dirty = true`. These limits only go down. | Working |
| Tests | `scripts/tests/test_source_layout.py` | Six tests for the two limits and their counting | Working |

No app code changed.

## 2. Current state and real screenshots

No UI change. The counts on `origin/main` 957eb20 are 266 fields and 163 lines.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Script tests | `python3 -m unittest discover -s scripts/tests` | Ran 72 tests in 2.630s: OK |
| Source layout | `python3 scripts/check-source-layout.py` | Passed |
| Rust format, tests, Clippy, release | none | Not run (no Rust changed) |
| App launch and audio | none | Not tested |

## 4. Known issues and limitations

The counts are text matches on formatted code. A `dirty` set through another variable name is not counted. A branch that adds a field or a mark will fail this check after merging main.

## 5. What remains: next priorities

P1: lower the limits after each batch of moves in the Studio split plan.

## 6. Git state and deliverables

- Branch: `claude/studio-ratchet`, from `origin/main` 957eb20.
- Committed and pushed: yes; see the pull request.
- Changed files: the two above and this report.
- Secret and privacy checks: read the diff.

## 7. Next-agent handoff

Never raise `STUDIO_FIELDS` or `STUDIO_DIRTY`. Put new state in a module's own type.
