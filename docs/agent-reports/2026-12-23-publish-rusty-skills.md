# Rusty Agent Report: 2026-12-23 / publish Rusty skills

> **Status:** Skills added on a branch. No application code changed. The installed copies on the owner's PC were not modified.
> **Agent:** Claude Code (Opus 5.6)

## What was added

The owner asked for the Rusty skills that existed only on their PC to be on GitHub beside `rusty-design`.

| Skill | Source | Purpose |
| --- | --- | --- |
| `rusty` | Local library copy | Routes assignments and handoffs; bundles the drum kit generator and drum research |
| `rusty-progress-chart` | Local library copy | Historical 65-row progress chart procedure and renderer |
| `rusty-engineering-suite` | Owner's `rusktyskillsuite.zip`, 13 December 2026 | 22 engineering, QA, review and design workflows |

Each folder is in `.agents/skills/`, with a relative symlink in `.claude/skills/` for Claude Code.

## Differences from the local copies

- Home-directory paths became `~`. The owner's full name and computer name were generalised.
- Python bytecode caches were left out.
- `rusty/references/SOURCES.sha256` was regenerated for the published files, and `SOURCES.md` explains why.
- Nine lines in the drum kit scripts carry `DevSkim: ignore` notes for 11 reviewed alerts. DS148264 flags seeded random numbers used for repeatable audio. DS162092 flags the player's deliberate localhost-only address.
- `render_chart.py` writes the snapshot after the chart renders, so a failed render no longer leaves the data ahead of the chart.

## Limits

- `rusty` and `rusty-progress-chart` point to the launch plan in `~/Desktop/Rustie-launch-plan`, which is not in this repository. Those routes work only on the owner's PC.
- `rusty/references/project-context/` is a historical snapshot from 10 December. Some of its relative links lead to files that were never bundled. The root `AGENTS.md` remains the authority.
- The current public progress chart is the [Launch Queue](../launch-progress/README.md). The 65-row chart is historical.

## Verification

- Checksum manifest, scan for home paths and credential patterns, repository script tests and licence compliance check passed.
- The bundled drum kit generator produced a 12-sample kit. No listening check was made.
- The local Rust suite was not run because no Rust file changed.
