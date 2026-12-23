# Code simplification

Find redundant abstractions, dead paths, duplicated logic and unnecessary complexity in Rusty without breaking DAW behavior or real-time guarantees.

## Workflow
1. Establish baseline commit and existing tests. Inspect crate boundaries, call sites, public APIs, feature flags, generated code and platform-specific paths before declaring anything redundant.
2. Rank candidates by maintenance cost, duplicated behavior and evidence of reachability. Treat LOC as descriptive, not a goal. Preserve required separation for real-time, ownership and plugin isolation.
3. Propose the smallest behavioral-equivalent refactor. Identify invariants and test gaps; avoid wholesale rewrites or dependency changes without authorization.
4. When authorized, implement in small changes, run targeted and workspace checks supported by the repo, compare behavior and benchmark hot paths. Verify all features/platforms that materially affect the removed code or mark them untested.
5. Report before/after complexity or duplication evidence, changed files, preserved behavior, tests and remaining risk. Do not remove unverified code merely because static search shows no direct use.
