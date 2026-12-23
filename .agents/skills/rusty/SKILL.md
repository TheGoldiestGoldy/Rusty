---
name: Rusty
description: Route Rusty DAW launch assignments, handoffs, QA and drum kit work to the current plan. Use the dedicated design or progress skill for those tasks.
---

# Rusty

<!-- rusty-chart-authority:v1 -->
## Rusty chart source
For Rusty only, read [chart authority](~/Desktop/Rustie-launch-plan/progress-chart/README.md) at pickup and before progress reporting. Run `~/Desktop/Rustie-launch-plan/progress-chart/publish.py check`. Use the sole local `progress-chart/snapshot.json` through that publisher. Remote agents read [codex/rusty-progress](https://github.com/TheGoldiestGoldy/Rusty/tree/codex/rusty-progress) at its current tip, including AGENTS.md and progress.json. Use that edition's JPEG and vector PDF. Reconcile evidence at each milestone. Report stale or unavailable data and the last verified date. Never regenerate estimates from a seed, a chat or PR counts. This rule supersedes older chart workflows only.
<!-- rusty-chart-authority:end -->


Use the relevant route only. The live plan is ~/Desktop/Rustie-launch-plan. The bundled December 10 project files are historical.

## A selected assignment

- Read the checkout's AGENTS.md, [operating policy](~/Desktop/Rustie-launch-plan/cube-sprint/orchestration/OPERATING-POLICY.md), [common rules](~/Desktop/Rustie-launch-plan/agents/00-COMMON-RULES.md), [execution contract](~/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/EXECUTION-CONTRACT.md), selected card, latest applicable owner decision and designated handoff. Verify ownership, branch, dependencies and PR. Preserve other work and the coordinator pause. No automatic next assignment or provider fallback.
- Follow the [PR workflow](~/Desktop/Rustie-launch-plan/PR-WORKFLOW.md) for implementation. The writer handles testing, push, draft PR, one fresh independent read-only review subagent, repairs and CI through recheck without owner relay. Honor narrower scope and separate merge, install, publication and physical acceptance gates. A reviewer returns evidence directly and never delegates.
- Run `python3 ~/Desktop/Rustie-launch-plan/storage-guard.py --check` before launch, builds, review, install or archive and before handoff. Follow the [storage policy](~/Desktop/Rustie-launch-plan/STORAGE-POLICY.md).
- Update the existing [resume handoff](~/Desktop/Rustie-launch-plan/agents/skills/rusty-usage-handoff/SKILL.md) on pickup, at verified milestones and before interruption. Preserve acceptance criteria. Separate tested revisions, review, merge, installation and owner acceptance. Never infer listening or progress.

## Only as needed

- Launch prompt, dependencies or model selection — [prompt](~/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/LAUNCH-PROMPT.md), [order](~/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/EXECUTION-ORDER.md), [allocation](~/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/MODEL-ALLOCATION.md) and [subscription rules](~/Desktop/Rustie-launch-plan/reference/SUBSCRIPTION-SPRINT.md).
- User-visible Rusty work — read the checkout's rusty-design skill before changes, or the [library copy](~/.agents/skills/rusty-design/SKILL.md) if absent.
- Progress chart — [rusty-progress-chart](~/.agents/skills/rusty-progress-chart/SKILL.md).
- Drum kit creation or audit — [drum kit](drum-kit/GUIDE.md). Use a fresh output directory and ZIP. For synthesis research start with [research](drum-synthesis-research/GUIDE.md).
