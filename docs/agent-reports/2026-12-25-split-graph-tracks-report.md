# Rustie Agent Report: 25 December 2026 / Graph builder, parts 2 and 3

> **Status:** Implemented. Parts G2 and G3; the graph builder split is complete.
> **Workspace:** `split-graph2` worktree, branch `claude/split-graph-arms`
> **Agent and date:** Claude Code, 25 December 2026

## 1. What I implemented

No behaviour change is intended.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Test first | `crates/daw-ui/src/studio_graph_build_tests.rs`, `test_data/graph-order/` | Two more audio tracks listen to audio tracks, one with its MON off and one on, so live routes with a tap source are recorded. Every sidechain link is listed. New values were recorded on unchanged code; the differences in nodes and routes were additions only. | Working |
| MIDI tracks (G2) | `studio_graph_build.rs`, `studio.rs` | `build_midi_track` | Working |
| Audio and frozen tracks (G3) | `studio_graph_build.rs`, `studio.rs` | `build_tracks`, `build_frozen_track`, `build_audio_track`. All fields of `GraphBuild` are private. `TrackMedia` carries the prepared media. | Working |
| Limits and map | `scripts/check-source-layout.py`, `docs/CODEBASE_MAP.md` | Lowered the limit of `studio.rs` from 7,000 to 5,800 lines. | Working |

## 2. Current state and real screenshots

Nothing visible changed, so there are no screenshots. `studio.rs` went from 6,656 to 5,597 lines. `studio_graph_build.rs` has about 1,680.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Extended test on the old code | the four `graph_build_tests` | 4 passed |
| Test catches a change | removed the tap source from the route | The order test failed |
| Exact sound | hash of every sample's bits for all four renders, on one computer: old code against G2, then G2 against G3 | Identical |
| Focused tests, after merging `main` | `scripts/test-local.py -p daw-ui` with graph, send, sidechain, session, export, plug-in, rack, monitor, live-edit, freeze, MIDI, warp, stream, media and drum filters | 881 passed, 0 failed |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `cargo clippy -p daw-ui --all-targets --locked -- -D warnings`, and again with `--features native-pipewire` | Passed |
| Layout | `python3 scripts/check-source-layout.py` | Passed |
| Full workspace tests, `rt_no_alloc`, release build | left to the supervisor | Not run |
| App launch, audio output | none | Not tested |

## 4. Known issues and limitations

- The recorded project has no external plug-in that runs; worker adoption relies on the existing plug-in tests.
- The list of sidechain links shows the two nodes, not the slot in the keyed node.
- The prepared media is declared before the graph, so a build that stops early still drops the graph first, as before. No test checks that order.
- `build_midi_track` and `build_audio_track` are still long. They were moved, not rewritten.

## 5. What remains: next priorities

P2: split the two long track methods, in a change of their own.

## 6. Git state and deliverables

- Branch `claude/split-graph-arms`, committed and pushed; the draft pull request has the current commit.
- Changed files: those in section 1 and this report.
- Secret and privacy checks: the diff holds only moved code, node numbers and values of generated tones.

## 7. Next-agent handoff

Read the header of `studio_graph_build.rs`. To compare two builds exactly, set `RUSTY_GRAPH_ORDER_DIR` to a folder and compare the `.bits` files. Review the moves with `git diff -w --color-moved`.
