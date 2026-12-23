# PR review triage

Verify and address Rusty GitHub PR review comments from humans or automated reviewers.

## Workflow
1. Fetch PR head, changed files, review threads and CI. Map each comment to the current diff and determine whether it is stale, duplicate, actionable or uncertain.
2. Independently validate each claim using source, documented contracts and focused reproduction. Do not blindly accept or dismiss automated review findings.
3. Prioritize confirmed defects, propose minimal fixes and tests. If authorized, patch the branch and reply with concrete evidence; explain false positives respectfully.
4. Resolve only addressed threads when permitted. Do not dismiss required approvals or mark unverified issues resolved. Recheck exact head and summarize unresolved findings, checks and review readiness.
