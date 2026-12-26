# Rusty Agent Report: 26 December 2026 / Preview end in the status line, and review before GitHub

> **Status:** Implemented.
> **Workspace:** `Rusty-wt/preview-ended`, branch `claude/preview-ended-status`
> **Agent and date:** Claude, 26 December 2026 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Library | `crates/daw-ui/src/studio_factory.rs` | When a preview has played to its end, the status line changes from "playing ..." to "preview ended". A user's sample changes from "auditioning sample" to "sample selected". A newer message stays. | Working |
| Agent rules | `AGENTS.md`, the `rusty` skill, the pull request reference of the engineering skill | Owner decision of 26 December: an independent review approves the local commit before a pull request opens or gets a push. | Working |

## 2. Current state and real screenshots

Checked in the running debug app on an isolated display with a silent null output: a recorded factory instrument played to its end and the status line read "preview ended". No layout or control changed, so no picture is stored. Status text follows the lowercase one-line copy rule; the other rubric rows do not apply.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| New tests first | `a_finished_preview_no_longer_says_that_it_plays`, `a_finished_sample_says_what_to_do_with_it` | Both failed before the fix and pass after it |
| Format, Clippy, layout, licences, script tests | the commands in `AGENTS.md` | Passed |
| Rust tests | `python3 scripts/test-local.py` | 3,404 passed, 0 failed. Afterwards only an unneeded `mut` in a new test went away; the 331 Library tests passed again. |
| Audio thread | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 99 passed, 1 ignored |
| Audio output | Listening | **Not tested** |

## 4. Known issues and limitations

- None known in this change.

## 5. What remains: next priorities

- P1: the owner listens to a few Library previews.

## 6. Git state and deliverables

- Branch `claude/preview-ended-status`. The exact head is in the pull request.
- Secret and privacy check: no private paths or names in the changed files.

## 7. Next-agent handoff

Review comes before GitHub now. The steps are in the owner's PR workflow file and in `AGENTS.md`.
