# Rustie Agent Report: 2026-12-25 / split instrument handles

> **Status:** Implemented.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/split-instruments`
> **Agent and date:** Claude writer, 25 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Instrument handles | `crates/daw-ui/src/studio_instrument_sources.rs` | Seven `Studio` fields became one `InstrumentHandles` owner with private fields. Offline builds fill their own `KeyedHandles`. | Automated tests |
| Callers | `studio.rs`, `studio_graph_build.rs` and device files | Use the owner's methods. Same `Arc`s, same prune, clear and reset points. | Automated tests |
| Tests | `studio_instrument_handles_tests.rs` | Sharing across rebuilds, live-only pruning, offline isolation, project reset. Written and passing on the old code first. | Passed |

## 2. Current state and real screenshots

No visible change intended. The app was not opened.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | workspace suite | Not run |
| Clippy | `cargo clippy -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Release | release app build | Not run |
| App launch/UI | | Not tested |
| Audio output | | Not tested |
| Regression | `python3 scripts/test-local.py -p daw-ui -- instrument drum sampler native lnf1 preset soundfont graph_build factory` | 197 passed, 0 failed |
| Real time | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 92 passed, 1 ignored |
| Layout | `python3 scripts/check-source-layout.py` | Passed |

## 4. Known issues and limitations

Existing tests changed only in how they reach a handle; no assertion was changed. Hardware and listening are not tested.

## 5. What remains: next priorities

P1: run the full gates and get an independent review of the exact commit.

## 6. Git state and deliverables

- Branch: `claude/split-plugins-4`, from `origin/main` 6adc29d.
- Committed and pushed; draft pull request.
- No screenshots. The diff holds no private data or secrets.

## 7. Next-agent handoff

`InstrumentHandles::reset_for_project` keeps the SoundFont node handles on purpose; the next live build forgets them.
