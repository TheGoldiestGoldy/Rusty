# Progress verification

Calculate evidence-backed manual-plan progress for Rusty, including fractional gains, session attribution and unchanged runs.

## Workflow
1. Read the current manual plan only unless another scope is requested. Identify task weights, scoring rubric and previous verified snapshot. Do not invent missing weights or baseline percentages.
2. Map evidence to unique task IDs and acceptance milestones: implementation, tests, review, merge, hardware acceptance, as applicable. A PR, a passing test, or a proposed patch is not automatically full completion. Record evidence URLs/commit IDs and exact stage.
3. Apply the existing rubric consistently, deduplicate commits and agent sessions, and calculate weighted completion only when weights are known. Label missing data unknown. Store raw precision; report percentage-point change, including 0.5 or 1 point where supported.
4. Separate Codex/OpenCode/local sessions in history and do not double count cherry-picks. For each task retain previous/current score, delta, timestamp, session and reason. Preserve historical snapshots; correct mistakes with an audit note.
5. On chart requests include every verified gain since the prior chart; keep a compact dark/orange view readable at 50% zoom. Do not send repeated unchanged notices. Report blockers and uncertainty explicitly.
