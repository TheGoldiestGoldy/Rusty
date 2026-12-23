# Live progress dashboard

Design and implement a compact Rusty manual-plan progress dashboard driven by verified task history.

## Workflow
1. Identify authoritative plan and event source, task IDs, score rubric, weights, timestamps, session labels and evidence links. Define a typed event schema and derive current state by replay; deduplicate events by stable IDs.
2. Show overall progress only when weights are known. Show each task current score, percentage-point gain, blocked/unknown state and evidence. Keep all verified fractional gains; distinguish sessions by color plus labels, not color alone.
3. Use a dark/orange design consistent with Rusty branding, compact rows, readable type at 50% zoom, accessible contrast and clear empty/error/stale states. Separate historic data from demo fixtures.
4. Prefer simple static or incremental updates before real-time infrastructure. Protect private repo data and use read-only integration where sufficient. Avoid duplicating the manual plan as an independently editable source.
5. Verify totals against fixtures, loading/error states, responsive layout, duplicate/out-of-order updates and evidence links. Report data freshness and missing integrations.
