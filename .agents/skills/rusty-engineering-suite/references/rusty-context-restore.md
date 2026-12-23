# Context restore

Resume a Rusty coding task from a saved checkpoint while reconciling repository and manual-plan changes.

## Workflow
1. Locate the latest relevant checkpoint and task brief. Read it alongside actual branch, HEAD, status, diff and current plan. Treat stale claims as unverified until checked.
2. Compare saved/current commits, files, tests and ownership. Identify incoming changes, overlaps and evidence gaps. Never reset, overwrite or discard unrelated work.
3. Reconcile discrepancies using commits/PRs; ask for decisions only where genuinely blocked. Re-run outdated targeted checks if authorized.
4. Produce a short resumed-state report with verified completed work, remaining work, blockers and next action. Continue only within the assigned scope.
