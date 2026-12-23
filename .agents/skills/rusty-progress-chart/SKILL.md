---
name: rusty-progress-chart
description: Audit and update the classic Rusty launch bar chart for the 162-brief Launch Queue, one bar per exact Queue brief.
---

# Rusty Launch Queue bar chart

Read the [Launch Queue chart workflow](../../../docs/launch-progress/README.md) and [repository agent guide](../../../AGENTS.md). Use the 162-brief roster, current progress dataset and repository chart renderer on the current checkout (or verified GitHub main for remote reporting). Report assignments as **Queue NN** plus the exact title. The 65-row workflow, its desktop publisher, branch, bundled seeds and renderers are historical, not current inputs or fallbacks.

1. Start with the [roster](../../../docs/launch-progress/roster.json), [current progress](../../../docs/launch-progress/progress.json) and [scores](../../../docs/launch-progress/SCORES.md). Verify the revision and the evidence cutoff; if unavailable, report the last verified revision and date. Do not reconstruct estimates from chat or PR counts.
2. Reconcile only evidence relevant to the exact brief. Distinguish draft, reviewed, CI, merged, installed and owner or hardware acceptance. Leave a brief unscored when evidence is insufficient; do not treat it as zero. Preserve existing estimates unless the new evidence changes them. A chart report does not dispatch work or clear holds.
3. Follow the workflow’s regeneration and checks with [the canonical renderer](../../../scripts/render-launch-chart.py). Preserve the full 3840 × 2160 chart, roster order, group headings and one bar per brief. Verify the PNG, progress JSON and scores agree. Never use the historical renderer or seed to publish the active chart.
