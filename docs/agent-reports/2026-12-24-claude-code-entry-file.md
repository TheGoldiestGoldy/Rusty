# Rusty agent report: 24 December 2026 / Claude Code entry file

> **Status:** Implemented.
> **Agent and date:** Claude Code (Opus 5.6), 24 December 2026

## 1. What I implemented

`CLAUDE.md` in the root imports `AGENTS.md`. Claude Code loads `CLAUDE.md` when it starts, so it now gets the same rules as the tools that load `AGENTS.md`. There is still one copy of the rules.

## 2. Current state and real screenshots

No change to the application.

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| Import | Asked a fresh Claude Code session about a rule | Not tested: the command-line sign-in on this computer could not run a session. The `@path` import is standard Claude Code syntax |
| Source layout | `python3 scripts/check-source-layout.py` | Passed |
| Rust build and tests | No Rust source changed | Not run locally; hosted CI runs them |

## 4. Known issues and limitations

A branch that started before this change doesn't have the file until it merges main.

## 5. What remains: next priorities

Nothing for this change.

## 6. Git state and deliverables

Branch `claude/claude-entry`. Files: `CLAUDE.md` and this report.

## 7. Next-agent handoff

Change rules in `AGENTS.md`. Keep `CLAUDE.md` as the import only.
