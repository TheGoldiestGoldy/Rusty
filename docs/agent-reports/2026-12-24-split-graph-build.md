# Rustie Agent Report: 24 December 2026 / Graph builder, part 1

> **Status:** Implemented. Part G1 only; the MIDI and audio track arms have not moved.
> **Workspace:** `split-graph` worktree, branch `claude/split-graph-order`
> **Agent and date:** Claude Code, 25 December 2026

## 1. What I implemented

No behaviour change is intended.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Test first | `crates/daw-ui/src/studio_graph_build_tests.rs`, `test_data/graph-order/` | One project with every kind of channel. Checks node order, live routes and sound for realtime Arrangement and Session, an offline mix and an offline return. Three more tests check what a refused build leaves behind. | Working |
| Graph build | `crates/daw-ui/src/studio_graph_build.rs`, `studio.rs` | `GraphBuild` owns the build's locals. Timeline and metronome setup, buses, input taps, sends and finishing moved out of `compiled_export_routing`. | Working |
| Limits and map | `scripts/check-source-layout.py`, `docs/CODEBASE_MAP.md` | Lowered the limit of `studio.rs` from 7,400 to 7,000 lines. Added a map row. | Working |

## 2. Current state and real screenshots

Nothing visible changed, so there are no screenshots. `studio.rs` went from 7,076 to 6,652 lines.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Test on the old code | the four `graph_build_tests` before the move | 4 passed |
| Test catches changes | on the old code, reversed the order of buses, return sends, input taps and direct routes, and dropped rack sidechain keys, one at a time | The order test failed each time |
| Exact sound | hash of every sample's bits for all four renders, before and after, on one computer | Identical |
| Rust format | `cargo fmt --all` | Applied |
| Clippy | `cargo clippy -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Focused tests | `scripts/test-local.py -p daw-ui` with graph, send, sidechain, session, export, plug-in, rack, monitor and live-edit filters | 329 passed, 0 failed |
| Layout | `python3 scripts/check-source-layout.py` | Passed |
| Full workspace tests, `rt_no_alloc`, release build | left to the supervisor | Not run |
| App launch, audio output | none | Not tested |

## 4. Known issues and limitations

- The two track arms are still in `studio.rs`, so the fields of `GraphBuild` that they use are `pub(super)`. They should become private when the arms move.
- The recorded project has no external plug-in that runs. A refused bus plug-in in an export is tested; worker adoption relies on the existing plug-in tests.
- Fields of `GraphBuild` drop in the same order as the old locals, except that the private offline parameter handles now drop before the prepared media.
- Committed sound values allow a difference of 0.00002, because other processors may round differently.

## 5. What remains: next priorities

P1: G2 moves the MIDI arm and G3 the audio arm, both as `Studio` methods that take `&mut GraphBuild`. The order test must pass without new recorded values.

## 6. Git state and deliverables

- Branch `claude/split-graph-order`, committed and pushed; the draft pull request has the current commit.
- Changed files: those in section 1 and this report.
- Secret and privacy checks: read the diff; it holds only generated test tones and node numbers.

## 7. Next-agent handoff

Read the header of `studio_graph_build.rs`. To compare two builds exactly, set `RUSTY_GRAPH_ORDER_DIR` to a folder and compare the `.bits` files. G2 and G3 both edit `compiled_export_routing`, so merge them one at a time.
