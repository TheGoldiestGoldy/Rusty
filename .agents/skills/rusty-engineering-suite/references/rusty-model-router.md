# Model routing

Assign Rusty manual-plan work to available local, lightweight or stronger coding agents based on task risk, scope, context and validation needs.

## Workflow
1. Read each task brief and classify required context, file count, cross-crate dependencies, ambiguity, risk, acceptance criteria and hardware requirements. Check actual model availability, memory and tool permissions.
2. Route narrowly scoped mechanical changes, isolated tests, docs and well-specified small fixes to a capable lightweight/local model if context fits. Route architecture, concurrency, unsafe Rust, realtime DSP, PipeWire and cross-subsystem changes to stronger models with independent review. Do not infer capability from parameter count alone.
3. Give each agent a bounded scope, input files, constraints, expected diff and stop conditions. For proposal-only local agents explicitly prohibit test execution, commits and unrelated edits; assign tests to a separate authorized agent.
4. Avoid overlapping writers; use worktrees or explicit file ownership. Record model/session, outcome, review findings, retries and cost/time where known. Escalate after a reproducible failure rather than endless retries.
5. Compare actual acceptance rates on representative tasks before changing routing. Report rationale and uncertainty; do not pool account usage or bypass service limits.
