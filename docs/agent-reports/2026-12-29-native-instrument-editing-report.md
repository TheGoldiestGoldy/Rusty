# Rusty Agent Report: 2026-12-29 / native instrument editing

> **Status:** Partial. The requested source changes and focused tests are present, but independent review, visual qualification, release verification, installation and launch remain incomplete.
> **Workspace:** `/home/johnny/checkouts/impl-20261229`
> **Agent and date:** omp coding assistant / 2026-12-29

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Piano paste | `crates/daw-ui/src/studio_piano.rs`, `studio_piano_tools.rs`, `studio_piano_tool_tests.rs` | Tracks whether copied content came from an explicit range; ordinary native Copy/Paste anchors notes at the insertion line without retaining a range. | Working in focused tests |
| Native window geometry | `crates/daw-ui/src/studio_native_window.rs`, `studio.rs`, `studio_june.rs` | Shared logical-point design/chrome/minimum-scale policy; JUNE uses it for default sizing and resizable layout. | Working in focused tests; visual behavior not tested |
| Native scopes | `crates/daw-engine/src/engine.rs`, `graph.rs`, `graph/block.rs`, `studio_native_scope.rs`, `studio.rs`, `studio_june.rs`, `studio_ladder.rs` | Bounded atomic raw-source telemetry mailbox, native-node/revision matching, JUNE/LDR scope drawing, stale/quiet clearing, 30 Hz UI read cap. | Engine and instrument focused tests pass; visual and full RT evidence pending |
| Documentation | `CHANGELOG.md` | Added user-visible changelog entry. | Done |

## 2. Current state and real screenshots

No running-app screenshot was captured. UI visual qualification was not tested.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed after the latest edits |
| Native window tests | `python3 scripts/test-local.py -p daw-ui -- studio_native_window` | 2 passed |
| Piano regression | `python3 scripts/test-local.py -p daw-ui -- studio_piano` | 128 passed |
| JUNE focused tests | `python3 scripts/test-local.py -p daw-ui -- studio_june` | 9 passed; wrapper later stopped on storage post-check |
| LDR focused tests | `python3 scripts/test-local.py -p daw-ui -- studio_ladder` | 9 passed; wrapper later stopped on storage post-check |
| Native scope engine test | `python3 scripts/test-local.py -p daw-engine -- engine::tests::native_scope_publishes_requested_node_raw_source_with_revision` | 1 passed; wrapper later stopped on storage post-check |
| Storage | `storage-guard.py --check` | Passed after authorized reproducible build-cache cleanup at 58.69 GB; requires final rerun |
| Clippy, local suite, RT suite, release | Required repository commands | Clippy blocked by 13 unrelated pre-existing warnings; `rt_no_alloc` passed 100 tests; local/release not run |
| App launch/UI | Disposable profile / Xvfb / private PulseAudio | Not tested |
| Audio output/listening | Hardware and listening | Not tested |

## 4. Known issues and limitations

- Native scope telemetry currently identifies the flat built-in track node and intentionally rejects instrument racks; nested rack identity is not implemented.
- The raw-source mailbox publishes bounded spans but has not yet received dedicated wrong-node, stale, graph-swap, or RT no-allocation regression coverage.
- Workspace clippy is blocked by 13 pre-existing warnings in unrelated files (mostly `chunks_exact` modernization and one `NonZero` accessor); no new-file warning was reported.
- Commits `c2847d9ed7`, `2fd846f70b` and `811760e371` contain the implementation. Independent review requests were blocked by the review service credit limit; no PR review or merge exists.
- Visual sizing, waveform identity, stale clearing and quiet-idle behavior have not been qualified in the running app.

## 5. What remains: next priorities

- **P0:** Run the remaining local/release checks; formatting, source-layout, license, focused tests and `rt_no_alloc` have passed, while clippy is blocked by unrelated existing warnings.
- **P0:** Obtain independent Astra review of exact commit `f7bbc8fb67` when the review service is available, then fix/recheck every finding.
- **P1:** Run disposable-profile visual qualification at required sizes and DPI, then install from clean `main` and launch once.
- **P1:** Add focused telemetry tests for wrong node, stale publication, graph generation isolation and rack/session boundaries if the brief requires them.

## 6. Git state and deliverables

- Branch and HEAD: `main` at `f7bbc8fb67`.
- Committed: Yes. Pushed: No.
- Changed/untracked files: `crates/daw-engine/src/engine.rs`, `crates/daw-engine/src/native_scope.rs`, `crates/daw-engine/src/graph.rs`, `crates/daw-engine/src/graph/block.rs`, `crates/daw-ui/src/studio.rs`, `studio_meters.rs`, `studio_june.rs`, `studio_ladder.rs`, `studio_piano.rs`, `studio_piano_tool_tests.rs`, `studio_piano_tools.rs`, `studio_native_scope.rs`, `studio_native_window.rs`, `CHANGELOG.md`, this report.
- New screenshots: None.
- Secret/privacy checks: No secrets were added; no owner checkout changes were made.

## 7. Next-agent handoff

Read `AGENTS.md`, `crates/daw-ui/src/studio_native_scope.rs`, `studio_native_window.rs`, the engine telemetry diff and this report. First run `git diff --check`, `cargo fmt --all -- --check`, then the focused engine/UI tests after the latest edits. Use the authorized build-cache reclaim only when the storage guard blocks a build; preserve source and unique work. Do not claim visual, audio, install, merge or owner acceptance without direct evidence.
