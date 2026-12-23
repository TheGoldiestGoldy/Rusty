---
name: rusty-engineering-suite
description: Use for Rusty DAW engineering, audio realtime and performance audits,
  model routing, agent handoff, GitHub PRs, code health, QA, UI design, progress verification
  and dashboards. Route to the relevant bundled workflow; load only what is needed.
---

# Rusty Engineering Suite

## Operating constraints
Use the actual repository, manual-plan brief, current commit and available tools as evidence. Follow repository and user instructions; do not invent paths, credentials, test results or progress. Respect read/write scope, branch protections and explicit approval gates. If access is missing, state exactly what could not be verified and provide a useful next step.

## Workflow
Select one or more matching workflows below. Read their linked reference files before acting; follow their procedure and output expectations. Do not run every workflow on every request. For multi-step work, start with planning or investigation, then implementation within scope, validation, PR readiness, and verified progress as appropriate. For explicit proposal-only tasks, do not edit or test unless authorized.

## Workflow index
- [Realtime audio audit](references/rusty-realtime-audit.md): Audit Rusty audio callbacks, DSP hot paths, PipeWire, plugin processing and disk-streaming boundaries for real-time safety.
- [Performance optimization](references/rusty-performance.md): Profile Rusty DSP, streaming, rendering, startup, latency and resource usage; evaluate performance changes without sacrificing correctness.
- [Agent handoff](references/rusty-agent-handoff.md): Save and resume Rusty tasks across Codex, OpenCode, local models and teammates; prevent lost work, duplicate edits and falsely completed tasks.
- [Progress verification](references/rusty-progress-verifier.md): Calculate evidence-backed manual-plan progress for Rusty, including fractional gains, session attribution and unchanged runs.
- [UI and UX standards](references/rusty-ui-standard.md): Review or implement Rusty DAW interface consistency, usability, responsiveness, accessibility and design-token compliance.
- [Model routing](references/rusty-model-router.md): Assign Rusty manual-plan work to available local, lightweight or stronger coding agents based on task risk, scope, context and validation needs.
- [Code simplification](references/rusty-code-simplifier.md): Find redundant abstractions, dead paths, duplicated logic and unnecessary complexity in Rusty without breaking DAW behavior or real-time guarantees.
- [Pull request completion](references/rusty-pr-completion.md): Manage Rusty pull requests from scoped changes through CI, review, merge readiness and approved landing.
- [Engineering plan review](references/rusty-engineering-review.md): Review Rusty engineering plans before implementation, especially audio engine, PipeWire, plugins, export, storage and cross-crate changes.
- [Context save](references/rusty-context-save.md): Create a durable Rusty development checkpoint before ending or transferring a coding session.
- [Context restore](references/rusty-context-restore.md): Resume a Rusty coding task from a saved checkpoint while reconciling repository and manual-plan changes.
- [Design review](references/rusty-design-review.md): Audit an existing Rusty desktop interface, website or project dashboard for visual quality and usability.
- [Codebase health](references/rusty-code-health.md): Assess Rusty Rust workspace health using build, lint, test, dependency and maintenance evidence.
- [Benchmarking](references/rusty-benchmark.md): Run reproducible performance benchmarks and compare Rusty changes with a known baseline.
- [Design consultation](references/rusty-design-system.md): Define or refine Rusty design system, interface components and implementation guidance for desktop DAW or web dashboard.
- [Developer workflow review](references/rusty-developer-experience.md): Find and remove friction in Rusty onboarding, local builds, agent handoffs, CI and release workflows.
- [Root-cause investigation](references/rusty-investigate.md): Diagnose Rusty bugs, crashes, CI failures, audio dropouts and regressions before proposing a fix.
- [PR review triage](references/rusty-review-triage.md): Verify and address Rusty GitHub PR review comments from humans or automated reviewers.
- [Merge conflict resolution](references/rusty-merge-conflicts.md): Resolve authorized Git merge or rebase conflicts in Rusty without discarding either agent’s intended behavior.
- [Live progress dashboard](references/rusty-dashboard.md): Design and implement a compact Rusty manual-plan progress dashboard driven by verified task history.
- [End-to-end QA](references/rusty-qa.md): Test Rusty workflows and regressions across supported Linux desktop, audio engine, plugins, export and web surfaces.
- [Dashboard and visualization testing](references/rusty-dashboard-testing.md): Validate Rusty progress charts, dashboard calculations, accessibility, rendering and interactions.

## Completion
Report task ID, evidence, status, checks run, blockers and next action as relevant. Treat unsupported capabilities as unavailable, not simulated success.
