# Agent handoff

Save and resume Rusty tasks across Codex, OpenCode, local models and teammates; prevent lost work, duplicate edits and falsely completed tasks.

## Workflow
1. Identify manual-plan task ID, objective, acceptance criteria, assigned scope, branch/worktree and exact HEAD. Inspect current status without overwriting existing changes.
2. Write a checkpoint in an authorized handoff location: task ID, agent/session, UTC timestamp, base/head commits, changed files, decisions, commands/tests with results, outstanding items, blockers, next exact step and evidence links. Never include secrets.
3. Record whether edits are committed, uncommitted, or proposed only. Never mark proposed changes as merged. Preserve unrelated work and follow repository rules.
4. On resume, read the checkpoint and compare current HEAD, diff and plan. Reconcile drift before editing. If another agent owns overlapping files, coordinate or isolate work rather than overwriting.
5. Re-run stale checks as needed. Return a concise handoff and completion status. Do not assume a stopped session will restart automatically.
