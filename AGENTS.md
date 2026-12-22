# Rusty development progress: historical audit

This 65-task audit is historical evidence. Use the [Launch Queue on GitHub main](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/launch-progress/README.md) for the current [chart](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/launch-progress/Rusty-Launch-Progress.png) and [scores](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/launch-progress/SCORES.md). Do not carry historical percentages over to Launch Queue briefs.

Read [the verified 65-row snapshot](progress.json) and [the chart](chart.jpg) or [vector PDF](chart.pdf). These are dated engineering estimates. Release readiness requires a separate decision.

## For agents consulting this historical audit only

1. Resolve the current tip of **TheGoldiestGoldy/Rusty** branch **codex/rusty-progress**. Load `progress.json` and the assets from that same commit. Check the audit time, source revision and snapshot ID in your answer. Read the branch again on each request. Files from an earlier conversation can be stale.
2. Check the current main SHA against `main`. On mismatch, an unavailable branch, an invalid file, or newer unrecorded evidence, report the last verified date and the gap. If no verified file is available, say so. Never invent zeroes, start from a December seed or infer percentages from PR counts. A matching main alone cannot prove current hardware acceptance.
3. Display the supplied high-resolution JPEG inline and link the PDF. Preserve all 65 IDs in their four panels. NOW is the sum of dated segments. SESSION is the latest contribution in percentage points. A dash means no update. A signed zero marks a status update. Orange is reserved for the latest session. The gray base and previously reported colored segments retain their values. Corrections can restore old credit without counting it as new work.
4. Zero means no credited milestone for the numbered scope. A draft can have partial credit. Delivery typically carries 75 while verification remains. Historical scores can differ. A completed milestone is scoped to its acceptance record. A merge, installation or test alone cannot establish full acceptance. The deferred editor row 400 includes earlier instrument catalogue credit. The flagship synth is still deferred.
5. The launch-plan snapshot on the maintainer's machine is the sole writable record. This branch is its generated public view. Never edit these files independently. Return new evidence to the maintainer with brief ID, exact revision, test result, delivery stage and remaining checks. Keep release, owner and physical acceptance distinct.

The JSON uses zero-based positions in the ordered legend for segment keys. Check `SHA256SUMS` for file integrity. Briefer public stage labels omit private evidence. The source revision identifies the main branch examined at audit time, and can differ from a work-in-progress revision.

## Stage key

| Stage | Meaning |
| --- | --- |
| credited | Original accepted or previously closed scope |
| hardware | Delivery recorded with a physical check or audition outstanding |
| reviewed | Software milestone with further verification outstanding |
| partial | Some scope covered, other work remains |
| issue | Known issue or unresolved retest |
| draft | Partial implementation with work outside the delivered build |
| deferred | Postponed scope, previous credit retained |
| waiting | Numbered milestone has no verified credit yet |

The December 18 reconciliation restored two historical records. Brief 180 passed its tempo and meter checks on December 10. Brief 360 includes the accepted Chorus plus partial development work outside the shipped build. Brief 040 retains its measured tracking results and still requires direct ALSA listening. These notes describe that audit only. Always read the current JSON for later changes.
