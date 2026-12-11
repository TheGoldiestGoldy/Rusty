# Provenance

| File | Source | Treatment | SHA-256 |
| --- | --- | --- | --- |
| `references/te-design-book.md` | Owner-supplied `The Teenage Engineering design book play, constraint and OLED motion for menus a.md`, dated 11 December 2026, 81,409 bytes | verbatim copy | `c539f546afbbd96cfcad4414a2f540f315b17ae123616e7ca3e871777f7c2006` |
| `SKILL.md` | Written on 11 December 2026 from the book's Part 13 skill seed, adapted to Rusty's egui code, Ember/Grid tokens and `AGENTS.md` rules | authored | n/a |
| `references/rusty-adaptation.md` | Written on 11 December 2026 from the book and the code at `origin/main` `5918770` | authored | n/a |

## Owner decisions

- **11 December 2026, device-face control palette.** c1–c4 are `EG_COBALT` (new, `#4C7DFF`), `EG_AMBER`, `EG_BONE` and `EG_EMBER`. This lifts the brief rule "no new colours" for that one token only.

Record later decisions here with the date and the exact change.

## Confidence

- The book's observed facts (TE products, interviews, reviews) come from its own source list at the end of the book. The author of this skill did not re-verify them.
- The book says its hex values, timings and sizes are its own starting values, not TE measurements. This skill replaces its colours, fonts and sizes with Ember/Grid values and keeps its timings.
- The egui recipe in `references/rusty-adaptation.md` compiled and passed one headless frame against egui 0.33.3. It has not been run inside Rusty.

## Where it is installed

| Location | Who reads it |
| --- | --- |
| `.agents/skills/rusty-design/` in the repo (canonical) | Codex (its 0.173.0 binary contains the `.agents/skills` search path) and other harnesses that read `.agents/skills` |
| `.claude/skills/rusty-design`, a symlink to the canonical folder | Claude Code project skills |
| The "Design standard" section of `AGENTS.md` | Any harness that reads `AGENTS.md`, including those without skill support |
| `~/.agents/skills/rusty-design/`, a copy on the owner's workstation | Every local session, on any branch, outside the repo too |
| `~/.claude/skills/` and `~/.config/opencode/skills/` symlinks to the library copy | Claude Code and OpenCode user skills |

## Changing the skill

Change it in the repo through a reviewed PR, then refresh the library copy from the merged `main` checkout:

```bash
rsync -a --delete ~/Projects/Rustie/.agents/skills/rusty-design/ ~/.agents/skills/rusty-design/
```

When the library copy and a checkout disagree, the checkout's copy wins.
