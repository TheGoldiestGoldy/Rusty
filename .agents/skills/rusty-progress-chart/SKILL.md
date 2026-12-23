---
name: rusty-progress-chart
description: Audit and render the canonical 65-row Rusty progress or bar chart when requested. Preserve approved historical waves and owner-verified milestones.
---

# Rusty progress chart

<!-- rusty-chart-authority:v1 -->
## Rusty chart source
For Rusty only, read [chart authority](~/Desktop/Rustie-launch-plan/progress-chart/README.md) at pickup and before progress reporting. Run `~/Desktop/Rustie-launch-plan/progress-chart/publish.py check`. Use the sole local `progress-chart/snapshot.json` through that publisher. Remote agents read [codex/rusty-progress](https://github.com/TheGoldiestGoldy/Rusty/tree/codex/rusty-progress) at its current tip, including AGENTS.md and progress.json. Use that edition's JPEG and vector PDF. Reconcile evidence at each milestone. Report stale or unavailable data and the last verified date. Never regenerate estimates from a seed, a chat or PR counts. This rule supersedes older chart workflows only.
<!-- rusty-chart-authority:end -->


Follow the 12 December 2026 18:39 landscape standard. Use the newest verified roadmap and output pair under [~/Desktop/Rustie-launch-plan/progress-chart](~/Desktop/Rustie-launch-plan/progress-chart). The bundled December 10 PNG renderer and example seed are historical.

## Evidence and history

1. Establish the audit cutoff in Europe/Lisbon. Use the existing canonical snapshot, not percentages reconstructed from memory. On the owner workstation, read `~/Desktop/Rustie-launch-plan/progress-chart/snapshot.json`; also inspect the newest timestamped `final-optimized-manual-launch-*` directory, `EVIDENCE-LEDGER.csv`, `ROSTER.csv`, relevant agent handoffs, real worktrees and local/remote Git references. Use Desktop Commander or authorized Git connectors when available. Resolve the newest actual plan rather than assuming an old checkout is current. Do not fetch/reset/rebase/merge/build merely to produce a chart; the audit is read-only except the chart snapshot/output itself.
2. Compare the previous snapshot against actual new evidence. Distinguish committed, pushed, reviewed, CI, merged, installed, and owner-accepted. A worker launched, architecture prompt rewritten, preflight or approval alone does not establish new implemented features. Record important status-only events without increasing the bar. Assign a milestone estimate only where concrete work justifies it; preserve older scores absent evidence. The software-qualified ledger is not equivalent to 100% end-to-end acceptance. A merged/installed feature with remaining acceptance normally retains the established 75% milestone; do not convert it to 100% just because the ledger calls it qualified. Use the previous report's scale and explicitly justify deviations. Keep physical/owner and release gates separate. Never guess unobserved increments or session times.
3. Append one new session with a precise audit timestamp; record its per-row evidence and signed delta. Existing nonnegative segments must retain their exact amount and relative order. Previous orange changes to an unused non-orange color; all other historical session colors remain fixed. Orange `#FF9B54` is reserved for the latest session's segments and status markers. Each session has a unique legend color. Earlier progress is muted gray `#73676D`; never flatten tracked history into gray. If no score advances, show status-only events in orange and a zero numeric delta. If verified progress regresses, record an explicit correction with rationale and preserve the original snapshot; do not invent negative stacked segments. See `references/format.md` for the data model and visual rules.

4. Audit OpenCode session records, Claude Code, Codex, ChatGPT, GitHub, worktrees and uncommitted changes. Deduplicate overlapping evidence. Report coverage gaps, limitations, the audit timestamp and a dated legend. Preserve verified milestones. A merge alone never establishes completion.
5. Render a high-resolution inline JPEG and matching vector PDF. Use charcoal, high contrast and four panels in a two-by-two layout. Include all 65 rows with ID, full title, SESSION delta, segmented bar and NOW percentage. Use Audio & recovery, Core editing, Instruments MIDI & library and Packaging & release. Historical waves retain distinct colors. Reserve orange exclusively for new unreported progress.
6. Verify both outputs, totals, labels and panel ordering. Preserve the prior snapshot, check for concurrent changes and replace the live snapshot atomically only with verified data. Keep evidence and corrections. Do not count separate website work as a roadmap row.
