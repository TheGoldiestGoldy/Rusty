# Rusty Agent Report: 2026-12-25 / jumping into a stretched clip

> **Status:** Implemented in the engine; not listened to.
> **Workspace:** `Rusty-wt/stretch-gap`
> **Agent and date:** Claude Code, 25 December 2026

## 1. What I implemented

**Cause.** A warped voice learned about a seek only when the callback asked for its first frame at the new position. The worker then had to prime the stretcher, and the callback played silence until it had. This also happened on Play after a seek made while stopped.

**Fix.** The engine holds an Arrangement seek while each warped voice at the target, or starting less than 8,192 frames after it, renders its entry into the existing seam buffer. The old position keeps playing. The seek happens when all are ready, after 100 ms, or as soon as any later command arrives, so command order is unchanged. A newer seek replaces a waiting one without extending the limit. While stopped, the seek happens at once and the voices start preparing then. The callback uses atomics only.

A first version primed twice, once for the seam and once for the main ring. On a busy machine with 8 and 16 voices it reached the limit and left long gaps. The worker now carries on from the seam's stretcher, and unfinished seam work is dropped at the limit.

**Review of 3eb61d8.** Two findings, both reproduced by a failing test first. (1) The waiting seek took the prepared loop entry, so a loop wrap during the wait gave 320 silent frames. When a wrap falls inside the wait, looped clips now keep that entry, and the limit moves once to 100 ms after the wrap. (2) Takes and Session launches do not use the command queue, so they saw the old position and a take was rejected. The seek now happens before either is admitted, and before the Session trace stop, which had the same problem. The test stopped at the take, so the launch and trace-stop checks were not seen failing.

**Recheck of d5b241b.** A loop that wrapped exactly at the end of a callback was missed, because the next callback already stood at the loop start. Two aligned tests failed first, with 1,152 silent frames for a seek already waiting and 1,280 for one arriving in that callback. A wrap that has not been rendered yet now counts as a coming wrap.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Engine | `crates/daw-engine/src/engine.rs`, `graph.rs` | Held seek | Working in tests |
| Voice | `graph/warped_clip.rs`, new `graph/warped_clip/seek.rs` | Seek seam, continuation, hand-back to the loop | Working in tests |
| Tests | `tests/rt_no_alloc/warp_seek.rs`, `seek.rs` | Eight tests | Passing |
| Docs | `CHANGELOG.md`, `docs/KNOWN_LIMITATIONS.md` | Updated | Done |

## 2. Current state and real screenshots

No interface change. Before the fix the new test failed with `silent frames after each seek: [(30000, 128), (99000, 0), (130000, 128), (12000, 128), (40000, 128)]`. The second target was then moved from 1,000 to 64 frames before the clip; that stricter case was not run without the fix.

A temporary probe (release build, real-time pacing, 128-frame blocks, four seeks per row, no sound device; not committed) gave these times from sending the seek to its happening. The two versions ran under different machine load, so the rows are not a like-for-like comparison.

| Version | 1 voice | 8 voices | 16 voices | Load average |
| --- | --- | --- | --- | --- |
| First version | 16-22 ms, no gap | 99-104 ms, gaps in 2 of 4 | 102-106 ms, gaps in 4 of 4 | 49 |
| Final version | 8-11 ms, no gap | 21-27 ms, no gap | 35-40 ms, no gap | 6 |

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format, source layout | `cargo fmt --all`, `scripts/check-source-layout.py` | Passed |
| Engine unit tests | `cargo test -p daw-engine --release --locked --lib` | 647 passed, 0 failed, 11 ignored |
| Callback allocation | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 99 passed, 0 failed, 1 ignored |
| Transport and sequencer | the same with `loop_seam`, `sequencer`, `transport_boundaries`, `midi_fx_lifecycle`, `block_ramps` | 38 passed, 0 failed |
| Clippy | `cargo clippy -p daw-engine --all-targets --locked -- -D warnings` | Passed |
| Test conditions | Run with `rusty-cargo`, not `test-local.py` | Sound devices were not hidden from these tests |
| Workspace suite, `daw-ui` tests, app launch, audio output, listening | None | Not tested |

## 4. Known issues and limitations

- A gap remains possible when a clip is not ready within 100 ms or another command follows the seek at once. The final version was not measured on a heavily loaded machine.
- One seam buffer serves both the loop entry and a seek. A seek to just before the loop end can still leave a gap at the wrap, because the entry may not be prepared again in time. Not measured.
- If the loop is shorter than the wait, its entry is never lent out, so the seek can start with a gap after at most about 200 ms.
- The probe times above were taken before the review fixes and not repeated.
- All tracks wait together, so a seek to a stretched clip lands slightly later than before.
- `EngineCommand::Seek` during playback does not wait. In the interface, Arrangement seeks use the other path.
- A speed change within 2,048 frames after the target is not crossfaded, and the main stream primes a second time.

## 5. What remains: next priorities

P1: run the `daw-ui` tests; `studio_streaming_tests.rs` and `studio_recorder_tests.rs` use warped voices. P1: the owner listens to seeks into stretched clips. P2: repeat the probe with 16 voices under load.

## 6. Git state and deliverables

Branch `claude/stretch-seek-gap`; the draft PR shows the commit and files. No artifacts. The storage guard passed before and after each build, last at 66.94 GB of 70 GB, in the shared target. The diff was read for private details.

## 7. Next-agent handoff

Read the notes in `warped_clip.rs` and `seek.rs`, then `settle_held_seek` in `engine.rs`.
