# Rustie Agent Report: 2026-12-24 / speed checks and coverage

> **Status:** Implemented. Draft PR #302.
> **Workspace:** `Rusty-wt/speed-checks`
> **Agent and date:** Claude Code writer, 24 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Speed check | `.github/workflows/speed-and-coverage.yml`, `scripts/compare-speed.py`, `scripts/tests/test_compare_speed.py`, `crates/daw-core/examples/project_bench.rs` | Base and change built and run on one runner | Working |
| Coverage | the same workflow | `cargo-llvm-cov` 0.9.4, information only | Working |
| Unsafe comments | `scripts/check-source-layout.py`, its tests, `AGENTS.md`, three source files | `unsafe extern` blocks and `unsafe trait` need `// SAFETY:` | Working |

## 2. Current state and real screenshots

No interface change. From GitHub runs on commit `d55c145`:

- Speed job passed in 10 min 44 s (13 min 8 s on the run before). All 11 scenarios were between 0.99 and 1.01 times the base.
- Coverage job passed in 13 min 52 s: lines 82.07%, regions 81.61%, functions 81.09%. One half-written profile was skipped.
- The first coverage run failed with every test passing, because three half-written profiles stopped the merge. `--failure-mode all` fixed it.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | not run here; CI `check` | Passed on `d746b4d` |
| Clippy | `daw-core`, `daw-stretch`, `daw-plugin-host`, `daw-engine`, all targets, `-D warnings` | Passed |
| Script tests | `python3 -m unittest discover -s scripts/tests` | 61 passed |
| Source layout and licences | both scripts | Passed |
| Comparison on this computer | identical programs on both sides | 0.93 to 1.01 times, no failure |
| App launch/UI, audio output | not applicable | Not tested |

The new layout test and the ten comparison tests failed before the code existed.

## 4. Known issues and limitations

- Only two runs on GitHub show how much the numbers vary.
- No real engine slowdown was introduced to see the job turn red.
- The speed check does not notice a slowdown below 1.5 times, or one that adds 5 ms or less.
- It covers the render scenarios and in-memory save and load. It does not cover disk access, plug-ins or old-file upgrades.
- If a benchmark does not build against the base, that program is skipped with a warning.

## 5. What remains: next priorities

- P2: after some weeks of runs, tighten the 1.5 limit if the numbers stay this steady.

## 6. Git state and deliverables

- Branch: `claude/speed-checks`. Committed and pushed.
- Coverage HTML: the `coverage` artifact of each workflow run.
- Privacy: no personal paths, keys or project files added.

## 7. Next-agent handoff

Read the workflow and the top of `scripts/compare-speed.py`. Neither job is a required check, and the ruleset was not touched.
