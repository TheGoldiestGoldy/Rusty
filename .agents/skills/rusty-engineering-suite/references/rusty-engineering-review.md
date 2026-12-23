# Engineering plan review

Review Rusty engineering plans before implementation, especially audio engine, PipeWire, plugins, export, storage and cross-crate changes.

## Workflow
1. Read task brief, architecture, interfaces and relevant code. Separate verified facts from assumptions. Identify user outcome, acceptance criteria and out-of-scope work.
2. Trace data/control flow and thread ownership; review lifetimes, resource limits, error propagation, cancellation, backward compatibility, failure and recovery paths. For realtime changes check callback constraints and hardware acceptance.
3. Compare minimal viable design and alternatives with tradeoffs. Identify migration requirements, dependencies, risks, test plan and rollback. Flag unresolved decisions before coding.
4. Split work into independently reviewable tasks with explicit inputs, outputs, file ownership and testable milestones. Avoid needless layers.
5. Return prioritized findings, recommended plan, test matrix, open decisions and go/no-go rationale. No implementation unless requested.
