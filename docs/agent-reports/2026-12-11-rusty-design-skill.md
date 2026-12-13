# Rusty Agent Report: 2026-12-11 / rusty-design skill

> **Status:** Implemented. The skill exists, is wired into every entry point listed below and is committed on a branch. It is not pushed or merged. No application code changed.
> **Workspace:** `~/Projects/Rustie-wt/design-skill`, branch `design/rusty-design-skill` from `origin/main` `5918770`
> **Agent and date:** Claude Code (Opus 5.5), 2026-12-11 UTC

## 1. What I implemented

The owner supplied a Teenage Engineering design book and asked for it to become the design guide that every Rusty agent uses, in any harness or model. This change turns the book into a skill adapted to Rusty and routes every agent entry point to it.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Skill rules | `.agents/skills/rusty-design/SKILL.md` | Authority order, the surfaces each rule covers, an eight-step workflow, the device spec card, rules P1–P16 in Rusty terms, palette roles mapped to Ember/Grid tokens, the owner-chosen control colours, type, motion, navigation, copy, a 12-row rubric, red flags, legal limits and a book index | Documentation |
| Source book | `.agents/skills/rusty-design/references/te-design-book.md` | Verbatim copy; SHA-256 matches the owner's file | Documentation |
| Rusty detail | `.agents/skills/rusty-design/references/rusty-adaptation.md` | A compile-checked egui recipe for book R1, R2 and repaint, the many-of-one pattern (EQ8, pads), a book-to-Rusty spec map, a registry of shared painters, eight deviations observed in current code and a worked COMP "press" spec card | Documentation |
| Provenance | `.agents/skills/rusty-design/SOURCES.md` | Checksums, the owner decision, confidence limits, install locations and the sync command | Documentation |
| Claude Code discovery | `.claude/skills/rusty-design` (relative symlink to the canonical folder) | Project-level skill path | Working |
| Agent instructions | `AGENTS.md` | New "Design standard" section after the role section. Priority 9 now points to the skill and drops the blur allowance. | Documentation |
| PR gate | `.github/pull_request_template.md` | A design evidence line and a checkbox for the rubric score with a screenshot | Documentation |
| Docs index | `docs/README.md` | Row "How should it look and move?" | Documentation |

Owner decision recorded on 11 December 2026: device-face controls c1–c4 are `EG_COBALT` (`#4C7DFF`, new and not yet in code), `EG_AMBER`, `EG_BONE` and `EG_EMBER`. This lifts "no new colours" for that one token.

I also changed these files outside the repository; they are not committed:

| Location | Change |
| --- | --- |
| `~/.agents/skills/rusty-design/` | Library copy, identical to the committed folder (`diff -r` clean) |
| `~/.claude/skills/rusty-design`, `~/.config/opencode/skills/rusty-design` | Symlinks to the library copy, the same pattern as the existing `rusty` skill. No Codex link: Codex reads `~/.agents/skills` directly, and a link would list the skill twice. |
| `~/.agents/skills/rusty/SKILL.md` | Hard rule 8 and a route row that point to `rusty-design`. Noted in that skill's `references/SOURCES.md`. |
| `~/Desktop/Rustie-launch-plan/agents/00-COMMON-RULES.md` | The "UI look" rule now names the skill and the `EG_COBALT` exception. |

## 2. Current state and real screenshots

No UI changed, so there is no screenshot. The skill tells future agents to attach a screenshot of the running app with every rubric score.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Book copied byte for byte | `sha256sum` of the source and the copy | Both `c539f546…7c2006` |
| Skill frontmatter | Python parse: name pattern, description length | `rusty-design`, 336 characters, starts "Use when" |
| Links and cited paths | Python check of every relative link in the six changed or new docs, and every backticked repo path in the skill | 0 broken |
| Cited line numbers | `grep -n` on this branch for every `file:line` in `rusty-adaptation.md` | All corrected to this branch |
| egui recipe | Scratch crate with `egui = "=0.33.3"`: `cargo test --offline`, `cargo clippy --all-targets -- -D warnings` | 1 passed; Clippy clean. Not run inside Rusty. |
| Claude Code discovery | Library symlink observed in this session | The harness listed `rusty-design` as an available skill right after installation |
| Codex discovery | `grep -a` in the Codex 0.173.0 binary | `.agents/skills` string present. A real Codex session was not run. |
| OpenCode, Gemini CLI | Not installed on this host | Not tested |
| Whitespace | `git diff --check` and `git diff --cached --check` | Clean |
| Storage gate | `python3 ~/Desktop/Rustie-launch-plan/storage-guard.py --check` | Exit 0, 33.14 GB of 60 GB. The rise from 26.84 GB came from another agent's `~/.cache/rusty-build-210-review`. This task added a 50 MB worktree, a 120 KB library copy and a 201 MB scratch target outside the guarded paths. |
| Rust gates | `cargo fmt`, `cargo test --workspace`, Clippy, release build | Not run: no Rust source changed. The operating policy exempts plain documentation. |
| Behaviour test of the skill | Subagent pressure scenarios from the skill-writing method | Not run: the Rusty rules forbid helper agents. I applied the skill to COMP instead (worked example). |

## 4. Known issues and limitations

- `EG_COBALT` exists only in the skill. The first device face that uses it must add the constant to `ember_grid.rs`. Adding it now, unused, would trip `-D warnings`.
- The skill describes deviations in current code without fixing them: the single-colour `eg_knob` arc, LNF-1's five pages, gradient and scanline effects, Title Case chrome, mixed effect names, and COMP/FILTER pages longer than four controls. Each waits for a brief or the owner.
- Agents follow the skill only once they load it. Existing worktrees branched before this change have the older `AGENTS.md`, but the library copy and the common brief rules reach them.
- Until the branch merges, the repo copy exists only on `design/rusty-design-skill`. The library copy covers local agents meanwhile; cloud agents see the skill only after merge.
- I did not re-verify the book's external facts about TE products and interviews; its own source list covers them.
- The five-second test needs a person, so the skill lists it as owner acceptance.

## 5. What remains: next priorities

1. **P0:** Push the branch and open a PR so cloud agents and new worktrees receive the skill. This needs owner authorization.
2. **P1:** On the first device-face brief, add `EG_COBALT`, give `eg_knob` a colour argument and apply the spec card. COMP (worked example) or LNF-1 (five pages to four) are natural first candidates.
3. **P2:** Approve or veto Rusty's first character for empty states, and record it in the registry.

## 6. Git state and deliverables

- Branch `design/rusty-design-skill`, based on `origin/main` `5918770`. The commit SHA is in `git log` on that branch.
- Committed: yes, on that branch only. Pushed: no. Merged: no.
- The canonical checkout `~/Projects/Rustie` was not touched. Its local `main` is at `f6a69d6`, behind `origin/main`, with another agent's uncommitted `AGENTS.md` and script edits, all left as they were.
- New files: `.agents/skills/rusty-design/{SKILL.md,SOURCES.md,references/te-design-book.md,references/rusty-adaptation.md}`, `.claude/skills/rusty-design` (symlink) and this report. Modified: `AGENTS.md`, `.github/pull_request_template.md`, `docs/README.md`.
- Privacy: no credentials or private paths beyond the existing `~/` conventions. The book's byline uses the owner's first name, which already appears in repo docs.

## 7. Next-agent handoff

- Before any user-visible work, read `.agents/skills/rusty-design/SKILL.md`, and `references/rusty-adaptation.md` when you build a device face.
- Change the skill only through a PR. Then refresh the library copy with the `rsync` line in `SOURCES.md`, and record any owner decision there.
- Do not apply the listed deviations as drive-by fixes; each belongs to a surface's own brief.
