# Rustie Agent Report: 2026-12-25 / studio split 13a, one edit path

> **Status:** Implemented. Draft, not yet reviewed.
> **Workspace:** `~/Projects/Rusty-wt/split-edit-path`
> **Agent and date:** Claude Sonnet 5.6 writer, 2026-12-25

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Edit path | `studio_document.rs` | `Studio::edit_project` (marks unsaved) and `maintain_project` (does not) | Working in tests |
| Callers | `studio_history.rs`, `studio_sends.rs`, `studio_channel.rs` | Edits go through them. Sites that only marked after a successful change now check first, then edit | Working in tests |
| Tests | `studio_document_tests.rs` | Four tests | Working |

## 2. Current state and real screenshots

No visible change is intended. The app was not launched.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | `test-local.py -p daw-ui -- history send channel undo plugin_param master document` | 284 passed, 0 failed |
| Clippy | `cargo clippy -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Release | | Not run |
| App launch/UI | | Not tested |
| Audio output | | Not tested |
| Regression | `check-source-layout.py`, `check-license-compliance.py` | Passed |

The new tests failed first because the two methods did not exist. Full workspace tests and `rt_no_alloc` were not run.

## 4. Known issues and limitations

In the three files, I found no user edit that failed to mark the project unsaved. Writes that do not mark it:

- `ProjectHistory::relocate_impulses`, called from `finish_save`, rewrites impulse paths to match the file just written. It looks deliberate.
- `effect_chain_mut` (in `studio_sends.rs`) still hands out mutable access without marking. Its callers in other files were not audited.

## 5. What remains: next priorities

P1: plan part 13b, moving the other edits over in batches.

## 6. Git state and deliverables

- Branch: `claude/split-edit-path`, from `origin/main` 4be995b.
- Committed: Yes. Pushed: Yes.
- Storage guard passed (53.34 GB of 70 GB, above the advisory cleanup level).
- Secret/privacy checks: diff read; no secrets or private data.

## 7. Next-agent handoff

In 13b, check that a change will happen before calling `edit_project`, because it always marks.
