# The Rusty bar chart

A **Rusty bar chart** shows one bar per verified brief in the active launch plan. It does not show PR counts or certify release readiness.

## Optimized-plan cutover

The current files below are the last **legacy** snapshot, not the roster or a set of scores for the optimized plan. Preserve them and their history until the verified replacement is ready; do not use them to dispatch work under the new plan.

- Report the active brief ID and exact title together with the plan identifier, dated evidence, and remaining gates. If only a legacy ID is known, label it legacy and leave the new brief unmapped.
- Use the plan's actual roster, order, and groups. Do not generate IDs from a guessed numeric range. Carry prior credit only with a documented scope mapping and evidence; otherwise leave the new score unclaimed.
- To render a new dataset, give it a stable top-level `plan_id` and supply `--roster roster.json`. The roster has the same `plan_id` and ordered `groups` as the dataset; each roster row needs only `id` and `desc`. The renderer rejects mismatched plans, IDs, titles, and groups, including a legacy PNG supplied as the prior for a new plan.
- Start the new plan from its verified dataset, not the legacy PNG. Publish the new PNG, score table, dataset and roster together after verifying them. Keep the legacy snapshot identifiable as historical.

[Legacy chart](Rusty-Launch-Progress.png) · [Legacy scores](SCORES.md) · [Legacy dataset](progress.json) · [Renderer](../../scripts/render-launch-chart.py)

## Appearance

- One 16:9 image (1920 × 1080), with all plan groups visible together. No separate section images and no summary-only replacement. Two columns keep each stable brief ID, short label and exact percentage visible.
- Use the Rusty Ember/Grid style: near-black background, bone text, cobalt accents, high contrast, a shared 0–100 scale and progress stacked by session.
- Use distinct colors for distinct sessions. Use orange in the progress bars and session swatches **only** for gains first appearing on a published chart or backed by evidence from the last two hours. An older, already-charted gain uses its non-orange session color. Use an evidence timestamp with offset and label dates in Lisbon time. Recolor on the next authorized render, not as a standalone update.

## What the numbers mean

- A row’s score is its baseline plus its recorded percentage-point gains. **0% means no verified progress charted**, not that nothing works. **100% requires the complete acceptance scope for that task.** As a calibration point, about 75% can mean merged implementation with major hardware or acceptance checks still open; merger alone is not a score.
- Resolve stable IDs against the launch plan; use dated agent reports or exact-build acceptance evidence. Keep local verification, review, hosted checks, merge status, installed app/worker verification and hardware/listening separate. Do not infer completion from a PR comment, timestamp, test count or lines changed. Keep rejected tests and open gates explicit.
- The initial repository snapshot is the last published chart, based on the Dec 8 launch roster and GitHub evidence. It does not claim coverage of private manual runs. Use a newer verified live plan or owner acceptance when available; do not assume an unseen run passed or failed. One passing test is not automatically acceptance of an entire launch item.
- Any agent can report an increase. Include **task ID, last published → proposed estimate, dated evidence link or owner-approved reference, exact build if applicable, and remaining gates**. Use public-safe summaries in this repository; keep private files, paths and raw logs out of commits.

## Updating

Publish automatically when a task is **strictly more than 5 percentage points** above its last published score, not at exactly 5. Smaller verified gains can accumulate. A manual request for the chart can show the latest published snapshot without implying a new gain. Before publishing, re-read `main` to avoid double-counting another agent’s update. Do not inflate estimates to meet the threshold.

Append genuine dated sessions and positive score deltas to a patch; do not recreate or overwrite existing history. For a correction that lowers a score, document the reason and reconcile its baseline or segments explicitly rather than inserting a fake gain. All chart deliverables should be kept in the same commit, through the repository’s normal update process:

```sh
python3 scripts/render-launch-chart.py patch.json \
  --prior docs/launch-progress/Rusty-Launch-Progress.png \
  --write-dataset /tmp/rusty-progress.json \
  --write-scores /tmp/rusty-scores.md \
  -o /tmp/Rusty-Launch-Progress.png
```

The example above is the existing snapshot workflow. For an optimized-plan snapshot, pass its verified `--roster roster.json`; omit `--prior` and pass `--dataset optimized-progress.json` for the first render.

The renderer uses Pillow, the bundled Rusty fonts when present, and standard Linux fallback fonts. A patch has `sessions` entries of `[label, archive_color, evidence_timestamp]`, `asof`, `note`, and an `append` mapping from stable task ID to pairs of zero-based session index and positive percentage-point gain. Each new gain must use a session appended in that patch; new session indexes start at the prior dataset’s session count. Keep the first sentence of `note` short: it supplies the visible provenance in the PNG footer. Verify the active roster, exact deltas, 16:9 dimensions, matching JSON/PNG metadata and the orange rule before replacing the three files. The PNG embeds the identical dataset under `Rusty launch chart dataset`.

The chart updater watches GitHub PR activity, not all private agent sessions. Agents working elsewhere should send the evidence to the chart owner or add an approved, public-safe report to the repository. Do not tell the owner an update was published until the new snapshot is actually available.
