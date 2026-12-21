# Rusty Launch Queue bar chart

The current plan has **162 briefs, Queue 01 through Queue 162**. Start from the [current chart](Rusty-Launch-Progress.png), [scores and evidence](SCORES.md), [roster](roster.json), and [dataset](progress.json). The chart is a record of progress, not authorization to dispatch work or a release decision. The [legacy 65-task snapshot](legacy/README.md) is historical.

![One widescreen bar chart with all 162 Launch Queue briefs](Rusty-Launch-Progress.png)

## For agents

- Use **Queue NN** and the exact brief title from the roster. The owner’s active queue, prerequisites, holds, and writer assignments govern execution. A legacy ID can identify evidence, never a new assignment. Automated chart updates must use the active Queue dataset and renderer; retire old 65-task publishing jobs and never write new files into the archive. Do not count a similarly named legacy item twice or copy its score onto a new brief.
- Submit the Queue ID, title, earlier estimate and proposed estimate, dated source and exact build, completed checks, and remaining gates. Distinguish the kind of evidence: work in draft, changes merged, installed verification, and owner or hardware acceptance.
- A dash means **not yet scored**, not zero work. Initial estimates use 25% for scoped draft work, 50% for a substantive part or prerequisite delivered with the brief's own verification open, and 75% for a substantial merged implementation with major acceptance open. 100% requires the brief's full acceptance. Merger alone is not a score.
- Preserve the one-image 16:9 Ember/Grid format. Show all briefs in roster order with group headings and section continuations. Orange denotes new or recent evidence; re-render with the actual evidence timestamp. Do not add a percentage for an unverified claim or launch decision.

## Regenerate and verify

Use the verified roster with `scripts/render-launch-chart.py`. The current chart is 3840 × 2160. The renderer rejects a different plan, row order, grouping, or title, and will not let a legacy chart serve as the prior for this queue.

```sh
python3 scripts/render-launch-chart.py patch.json \
  --roster docs/launch-progress/roster.json \
  --prior docs/launch-progress/Rusty-Launch-Progress.png \
  --write-dataset /tmp/rusty-progress.json \
  --write-scores /tmp/rusty-scores.md \
  -o /tmp/Rusty-Launch-Progress.png
```

With no patch, use `--dataset docs/launch-progress/progress.json` instead of `--prior` to re-render without adding evidence. A patch has `sessions` entries of `[label, archive_color, evidence_timestamp_with_offset]`, optional `asof` and `note`, `append` mapping each Queue ID to pairs of new session indexes and positive integer percentage-point gains, and `evidence` mapping each changed Queue ID to a `summary` and `sources` list. Keep the existing publish threshold of **more than five verified percentage points** for automated progress updates; a manual request can show the current snapshot without inventing a gain.

Verify exact roster order and scores, image size, and equality of the embedded JSON and the dataset. Keep PNG, scores, roster and dataset synchronized. Do not publish private paths, plan notes, worktree logs, or internal assignment metadata; link to public evidence where available.
