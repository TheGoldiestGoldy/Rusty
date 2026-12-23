# Merge conflict resolution

Resolve authorized Git merge or rebase conflicts in Rusty without discarding either agent’s intended behavior.

## Workflow
1. Check status and operation type, current branch, base and both sides of each conflict. Preserve unrelated changes; avoid destructive reset, force-push and blanket ours/theirs selection.
2. Understand each side's intent from commits, task briefs, tests and call sites. Identify overlapping behavior, generated files and dependent changes.
3. Resolve semantically using the smallest combination preserving both intended fixes; regenerate derived files via their documented process where required. If behavior conflicts and policy is unclear, stop that file and report the decision needed.
4. Inspect resulting diff, ensure no conflict markers remain, run targeted tests plus required checks, and continue the existing Git operation only when authorized.
5. Report resolved files, decisions, checks, remaining conflicts and resulting commit state.
