# Rusty Agent Report: 2026-12-24 / stretched clip entry after a rewind

> **Status:** Partial. One dropout case fixed; others remain (section 4).
> **Workspace:** `Rusty-wt/stretch-gaps`
> **Agent and date:** Claude Code, 24 December 2026

## 1. What I implemented

A warped clip that had already played kept its worker at the old position. After a rewind to before the clip, the restart was only requested on the clip's first frame, so that frame and the following ones were silent while the stretcher primed. The lane now requests the restart up to 24,000 frames before the clip's start. A clip entry already prepared for a loop is left alone.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Engine | `crates/daw-engine/src/graph.rs`, `crates/daw-engine/src/graph/warped_clip.rs` | Early restart, atomics only | Working in tests |
| Tests | `warped_clip.rs`, `crates/daw-engine/tests/rt_no_alloc.rs` | Two regression tests | Working |
| Docs | `CHANGELOG.md`, `docs/KNOWN_LIMITATIONS.md` | Updated | Done |

## 2. Current state and real screenshots

No interface change. Before the fix, both new tests failed: "the clip was not restarted before its entry" and "the clip's first frames were silent after a rewind".

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Focused tests | `scripts/test-local.py -p daw-engine -- warp`, then `-- rew` | Both exit 0 |
| Callback allocation | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 92 passed, 0 failed, 1 ignored |
| Clippy | `cargo clippy -p daw-engine --all-targets --locked -- -D warnings` | Passed |
| Source layout | `scripts/check-source-layout.py` | Passed |
| Workspace tests, release build, app, audio output | None | Not tested |

## 4. Known issues and limitations

- A seek into a warped clip, or to just before one, can still give a gap.
- Clips that start within the cue distance of a seek target now prime alongside the clips being heard. The effect of that on a seek with many warped voices was not measured.
- The cue distance is in frames, so it is shorter in time at higher sample rates.

## 5. What remains: next priorities

P1: prepare seeks made while playback is stopped. Accept when Play after such a seek into a clip has no underrun. P2: measure seek gaps with 16 voices in a release build.

## 6. Git state and deliverables

Branch `claude/stretch-gaps`; the draft PR shows the commit and files. No artifacts. The diff was read for private details.

## 7. Next-agent handoff

Read the module notes in `warped_clip.rs`, then `ClipLane::cue_upcoming_warps`. Another worker owns the unreliable test `rejected_swap_deferred_restart_primes_streamed_warp_at_one_saved_map_origin`.
