# Rusty Agent Report: 26 December 2026 / Preview end in the status line, and review before GitHub

> **Status:** Implemented.
> **Workspace:** `Rusty-wt/preview-ended`, branch `claude/preview-ended-status`
> **Agent and date:** Claude, 26 December 2026 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Library | `crates/daw-ui/src/studio_factory.rs` | When a preview has played to its end, the status line changes from "playing ..." to "preview ended". A user's sample changes from "auditioning sample" to "sample selected". A newer message stays. The STOP key says "preview stopped", also while loading. A lost output during a user's sample shows its error. | Working |
| Agent rules | `AGENTS.md`, `.agents/skills/rusty/SKILL.md`, `.agents/skills/rusty-engineering-suite/references/rusty-pr-completion.md` | Owner decision of 26 December: an independent review approves the local commit before a pull request opens or gets a push. The owner's workflow files outside this repository say the same, and their originals are kept. | Working |

## 2. Current state and real screenshots

Checked in the running debug app on an isolated display with a silent null output: a recorded factory instrument played to its end and the status line read "preview ended". No layout or control changed, so no picture is stored. Status text follows the lowercase one-line copy rule; the other rubric rows do not apply.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| New tests first | `a_finished_preview_no_longer_says_that_it_plays`, `a_finished_sample_says_what_to_do_with_it` | Both failed before the fix and pass after it |
| Review findings | `the_stop_key_says_that_the_preview_was_stopped`, `losing_the_output_during_a_sample_is_not_its_end` | Added after the private review. Both fail when their fix is taken out |
| Format, Clippy, layout, licences, script tests | the commands in `AGENTS.md` | Passed |
| Rust tests | `python3 scripts/test-local.py` | 3,406 passed, 0 failed. The last merge of `main` came after this and changed no Rust code; the script, layout and licence checks ran again. |
| Audio thread | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 99 passed, 1 ignored |
| Audio output | Listening | **Not tested** |

## 4. Known issues and limitations

- About 80 older task cards outside this repository still print the old order. The workflow and code rules they link to override it.

## 5. What remains: next priorities

- P1: the owner listens to a few Library previews.

## 6. Git state and deliverables

- Branch `claude/preview-ended-status`. Committed: yes. Pushed: after the private review. The exact head is in the pull request.
- Changed files: those in section 1 and `studio_factory_tests.rs`, `CHANGELOG.md` and this report. No new pictures.
- Secret and privacy check: no private paths or names in the changed files.

## 7. Next-agent handoff

Review comes before GitHub now. The steps are in the owner's PR workflow file and in `AGENTS.md`.
