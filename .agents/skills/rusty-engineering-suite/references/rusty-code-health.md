# Codebase health

Assess Rusty Rust workspace health using build, lint, test, dependency and maintenance evidence.

## Workflow
1. Inspect Cargo workspace, CI config, feature flags and repository instructions. Record commit and environment; select supported commands instead of assuming all features are compatible.
2. Run authorized formatting checks, cargo check, clippy and tests with the repository's required targets/features. Collect existing failures separately. Inspect dependency duplication, unsafe code boundaries, dead-code signals and large/complex modules where evidence supports it.
3. Rank findings by correctness, security, realtime risk, test gap and maintainability. Cite files, diagnostics and reproduction commands. Do not treat LOC, warnings or unused-looking APIs as definitive defects.
4. Recommend minimal repairs and verification steps. Do not mass-fix, upgrade dependencies or suppress warnings without scope approval. Report pass/fail/not run with reasons.
