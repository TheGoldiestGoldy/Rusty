# Final optimized manual launch — execution contract (10 December 2026)

This dated pack replaces the December 8 **execution overlay**, not the original scope or owner decisions. All 65 numbered IDs remain traceable. Never lower acceptance criteria to save tokens. The selected card plus this contract and current live original numbered handoff are the only mandatory first read. Source briefs referenced in the card supply binding scoped technical details; their historic scheduling is retired. Read only the relevant decided scope/tests, not unrelated agent histories. Repository AGENTS.md and applicable original engineering policy remain binding; if a conflict exists, newer dated owner decisions prevail. No autonomous dispatch or helpers.

## 1. Pickup — bounded and evidence-driven
Owner selects one ID; no overlapping writers, at most two owner-directed product/review lanes and one heavy local Cargo build. A reviewer consumes a lane. Run:
    PLAN="$HOME/Desktop/Rustie-launch-plan"
    python3 "$PLAN/storage-guard.py" --check
    git -C "$HOME/Projects/Rustie" worktree list
    git -C "$HOME/Projects/Rustie" status --short --branch
    git -C "$HOME/Projects/Rustie" rev-parse origin/main
    gh pr list --repo TheGoldiestGoldy/Rusty --state open
Use authorized fetch if needed and check actual live writer ownership and original handoff. Canonical checkout is dirty and behind; NEVER reset/pull/switch/clean it. Use existing assigned worktree if safe or clean assigned branch/worktree at verified accepted main. Do not copy entire worktrees/targets. Preserve all unique local/ignored/untracked work, branch refs and patches; no force. Check prerequisites against actual accepted software/owner evidence, not this snapshot alone. If prerequisite fails, record exact blocker and stop. No calendar-based waiver. Physical gates remain separate only when already explicitly deferred by source/owner policy.

## 2. Engineer role and bounded investigation
The architect owns decisions in the cards. Execute them in order. First use the listed source paths and symbols; locate current equivalents with targeted rg, inspect existing implementation and add a focused failing regression for each real missing behavior. If behavior exists, verify and skip editing it. No repository-wide exploration or speculative rewriting. Keep every acceptance criterion; do not mock away normal UI or plugin/physical tests. Do not invent a new clock, protocol, schema, DSP algorithm, dependency or second implementation. When a named interface does not exist or a decision conflicts with actual code, record exact path/symbol, observed failure, minimal alternatives and the required decision; send back to architect. After an initial bounded diagnostic pass and one focused repair attempt, persistent uncertainty on RT, data integrity, plugin protocol, schema, algorithm or licensing is an escalation, not a reason to burn another long speculative turn. Routine local debugging and known fix/test iterations are always the engineer's job. Never disable a test, change thresholds or claim unrun checks. All original scope and tests stay binding.

## 3. Storage and commands
Live STORAGE-POLICY.md: active development budget 60 GB decimal, plan reuse at 24, inventory/reclaim verified reproducible outputs before growth at 32, stop new builds at 40. Do not confuse budget with hard stop. Use the wrapper at $PLAN/rusty-cargo (one shared locked target; CARGO_INCREMENTAL=0). Storage before launch/build/review/install/archive and after builds/handoff; estimate peak transient growth. No forced cleanup, duplicate targets or hidden cache. Independent reviewer scratch isolated and accounted. Product media RAM budget is separate.
From assigned worktree, verify repository toolchain (CI used 1.97.0 at audit; if it changes use repository pin). Focused local commands use:
    "$PLAN/rusty-cargo" +1.97.0 test --locked -p <crate> <test_filter>
For the final changed product tree run (unless exact applicable accepted evidence already exists):
    "$PLAN/rusty-cargo" +1.97.0 fmt --all -- --check
    "$PLAN/rusty-cargo" +1.97.0 clippy --workspace --all-targets --locked -- -D warnings
    xvfb-run -a -e /dev/stderr "$PLAN/rusty-cargo" +1.97.0 test --workspace --locked
    "$PLAN/rusty-cargo" +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc
    python3 -m unittest discover -s scripts/tests -v
    python3 scripts/check-license-compliance.py
    python3 scripts/generate-third-party-notices.py --check
    git diff --check
RT guard mandatory for RT changes; follow actual current CI and all original fixtures, including optional ignored plugin tests when applicable. Do not run full workspace after each mechanical edit; focused checks per slice, one final full qualification per stable candidate, rerun affected gates after fixes and rebase. Evidence reuse requires same applicable source/tree/environment/workload with rationale. Docs/evidence-only jobs use scoped validation and required CI rather than unnecessary product rebuilds.

## 4. Every engineer owns the delivery loop
Implement -> test -> fix -> commit scoped owned changes -> push exact tested head -> reuse applicable open PR or create focused new PR (do not resurrect merged PR) -> obtain required independent exact-head review -> fix review/CI findings -> verify combined tree -> merge when authorized -> install from clean merged main with existing install script -> verify matching app/worker manifests/checksums and normal launcher -> smoke actual feature. Use existing CI; never bypass protection or self-review. Owner selects reviewer independently. If review is required and not available, mark pending with exact head and questions; resume same assignment until merged/installed, not a new task. Check exact combined candidate after main moves. Agent owns bugfix/merge/commit; only genuine owner gates prevent finishing. For no-op qualification log evidence; no empty commits. For docs-only use appropriate scoped checks and merge rules. No false proof of listening. Owner gates: schema changes, licensing/new dependency, feature removal, explicit physical acceptance, signing, public release and communication. Existing authorization to merge ordinary scoped changes after required checks remains.

## 5. End record
Append to live original numbered Resume handoff and this pack ledger: ID, timestamp, writer exit, worktree/branch/base/tested SHA/tree, changed/preserved paths, test and acceptance per row, commands/results/logs, CI/review exact head, merge SHA, installed pair SHA, owner gate, storage before/after/target/cleanup, next exact action. Mark distinct IMPLEMENTED / TESTED / REVIEWED / MERGED / INSTALLED / OWNER-ACCEPTED, never a generic 100% for partial evidence. No dispatch of next agent. Stop only after delivery or precise genuine blocker. On actual provider limit checkpoint and stop; usage counters only if exposed. No paid fallback, no account rotation, no background agent.

## Binding authorities
- reference/CONFIRMATIONS.md and OWNER-LAUNCH-CHECKLIST.md under original plan root (dated D1 Signalsmith and D2 lilv already approved; license validation still required; schema9 currently accepted).
- manual-launch/HOW-TO-LAUNCH.md, agents/00-COMMON-RULES.md, agents/skills/rusty-usage-handoff/SKILL.md, cube-sprint/orchestration/OPERATING-POLICY.md, STORAGE-POLICY.md.
- Parked native PipeWire PR81 remains parked. .rusty sole supported extension; never delete existing files. Owner personally authors Flathub submission communications.

## Precision Timing addendum

For 260-2A, 260-2B and 260-2C, follow the [Precision Timing launch order](precision-timing-agents/README.md) and the dedicated handoff linked by the selected brief. The handoff serves as the numbered Resume handoff and feeds the same evidence ledger. The original owner, review, storage, install and release gates apply.

## Reuse-first amendment

For an amended card, follow the dated section first, then its surviving original scope and tests. The [registry](UPSTREAM-DSP-REGISTRY.md) names the exact audited source and [architecture](REUSE-ARCHITECTURE.md) carries the shared evidence gates. For a held card, the owner's next launch can select the bounded qualification assignment only. Record pass, failing fixture and narrow fallback before exposing that dependency or saved shape to product. Existing approvals for D1/D2 apply to the stated technologies, with technical and license validation still due. Existing 220 ownership and manifest gate remain; merged 180/201 references are available for residual owner acceptance only. Restore previous card versions from [the verified backup](recovery/pre-reuse-2026-12-10/README.md).
