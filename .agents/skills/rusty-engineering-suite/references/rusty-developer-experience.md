# Developer workflow review

Find and remove friction in Rusty onboarding, local builds, agent handoffs, CI and release workflows.

## Workflow
1. Walk the actual path from checkout to build/test/PR using current docs and authorized execution. Record commands, time, failures and manual steps; distinguish observed friction from anecdote.
2. Review environment setup, feature selection, caching, test feedback, task handoff, worktree isolation and reproducibility. Identify repeated manual steps and failure recovery gaps.
3. Rank improvements by frequency, time saved, risk and effort. Favor one source of truth, scripts and CI parity over more dashboards or process layers.
4. Propose incremental fixes with owners, acceptance metrics and rollback. Test any authorized changes against a clean environment where possible; report what could not be reproduced.
