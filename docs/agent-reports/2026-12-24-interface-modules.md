# Rusty agent report: 24 December 2026 / Interface modules and current guidance

> **Status:** Implemented and tested without sound devices.
> **Agent:** Claude Code (Opus 5.6). Follows the damaged files change.

## 1. What I implemented

`studio.rs` pasted about 100 files into one namespace with `include!`. The formatter skipped them, code scanning reported their problems at the wrong line, and any part could use any private item.

- `scripts/ui_modules.py convert` made every pasted file a real module and formatted it. Items stay private unless another file names them. Test modules of 200 lines or more moved to their own files. No statement was changed by hand in that commit.
- `scripts/ui_modules.py port origin/main` moves an older branch to the new layout and merges main.
- `scripts/check-source-layout.py` runs in CI. It stops pasted source, files that grow past their limit, and interface code that waits for a program.
- `scripts/test-local.py` runs the tests without access to sound devices, like CI.
- `AGENTS.md` holds only current rules. The dated notes moved to `docs/history/`. The codebase map is new.
- Three small fixes from review: the hint about an open file window shows above older messages, a waiting audio track is not added under an open window, and an error that is not about a device loss stays in view after one.

## 2. Current state and real screenshots

Nothing looks different, so there are no new screenshots. `studio_recording.rs` went from about 28,000 lines to 9,000, with its tests in a file of their own.

## 3. Verification

The number of tests is the same before and after the conversion: 1,664 in `daw-ui`. The three fixes each have a test that failed first. The pull request records the full results and the branches used to try `port`.

## 4. Known issues and limitations

- This is a first step. `Studio` is still one large type, and seven interface and engine files are longer than 4,500 lines.
- `use super::*;` still gives each module everything its parent exports.
- The layout check recognises the usual ways to wait for a program. It can't see every way to block.
- While a file window is open, MON can't be switched off by mouse until the window is answered or cancelled with Esc.

## 5. What remains

Move state out of `Studio` into the part that owns it, one part at a time, when someone works there. Start with recording and MIDI input.

## 6. Git state

Branch `claude/ui-modules`. The pull request records the tested head. `.git-blame-ignore-revs` names the mechanical commit.

## 7. Next-agent handoff

Read `AGENTS.md`. If your branch is older than this change, run `scripts/ui_modules.py port origin/main` from a clean worktree before anything else.
