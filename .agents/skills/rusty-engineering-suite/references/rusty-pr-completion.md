# Pull request completion

Manage Rusty pull requests from scoped changes through CI, review, merge readiness and approved landing.

## Workflow
1. Inspect repository instructions, branch, status, diff and task ID. Do not include unrelated edits or secrets. Check whether a PR already exists for the branch.
2. Run required formatting, lint, tests and relevant hardware/benchmark gates available. Record commands and failures; distinguish environmental failures from defects.
3. If authorized, commit only scoped changes. Get an independent read-only review of that local commit, and fix and recheck until it approves. Then push to the intended branch and create/update a PR with acceptance criteria, evidence, risks and unverified checks. Never force-push or bypass branch protection.
4. Read CI and review threads for the exact current head. Investigate failures, fix confirmed issues together, re-run affected tests, get the local commit rechecked, push once and respond with evidence. Stop at a permission or external dependency blocker; do not pretend to monitor asynchronously.
5. Report merge readiness and exact head SHA. Request explicit approval for landing if not already authorized; obey required checks and merge policies. Verify actual merged state before marking the task merged.
