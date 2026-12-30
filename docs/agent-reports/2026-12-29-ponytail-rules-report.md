# Rustie Agent Report: 2026-12-29 / Ponytail rules

> **Status:** Implemented.
> **Workspace:** cloud clone, branch `agents/ponytail-rules`
> **Agent and date:** Claude Sonnet 5.6, 2026-12-29 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Agent rules | `AGENTS.md` | Short "Keep changes small" section adapted from Ponytail `c018488`; existing rules take priority | Working as repository text |
| Licence | `third_party/ponytail/LICENSE` | Upstream MIT text | Working |

No plugin, hook, script or dependency was installed. `CLAUDE.md` already imports `AGENTS.md`.

## 2. Current state and real screenshots

No user-visible change, so there are no screenshots.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Source layout | `python3 scripts/check-source-layout.py` | Passed |
| Licence compliance | `python3 scripts/check-license-compliance.py` | Passed |
| Script tests | `python3 -m unittest discover -s scripts/tests` | 101 ran, 1 skipped, 2 errors: the pinned Rust 1.97.0 toolchain could not be downloaded here; left to CI |
| Rust checks | cargo format, Clippy, tests | Not run locally (no Rust source changed); left to CI |
| Effect on agent behaviour | A/B trial | Not tested |

## 4. Known issues and limitations

The rules are guidance and nothing enforces them. Their effect on cost or code size in this repository has not been measured. Branches get them only after taking in `main`.

## 5. What remains: next priorities

P2: after a few tasks, the owner can judge whether diffs are smaller without lost quality. To undo, revert this change.

## 6. Git state and deliverables

- Branch and HEAD: `agents/ponytail-rules`; see the pull request for the head commit.
- Committed: Yes. Pushed: after independent review.
- Changed files: `AGENTS.md`, `third_party/ponytail/LICENSE`, this report.
- Secret/privacy checks: read the full diff; it holds no private details or secrets.

## 7. Next-agent handoff

Read the new section in `AGENTS.md`. No follow-up work is required.
