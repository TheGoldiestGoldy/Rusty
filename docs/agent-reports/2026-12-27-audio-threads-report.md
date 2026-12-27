# Rustie Agent Report: 27 December 2026 / Flush denormals and wake only the render workers a song needs

> **Status:** Implemented. The RTKit part of the audit finding is not in this change.
> **Workspace:** `Rusty-wt/rt-threads`
> **Agent and date:** Claude Opus 5.6, 27 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Denormals | `denormal.rs`, `engine.rs`, `parallel.rs` | The audio callback and every render worker treat numbers far below hearing as zero. The caller's setting is restored afterwards, also after a panic. | Working |
| Worker wake-ups | `parallel.rs`, `engine.rs` | Playback wakes only as many workers as keep the block within an eighth of its duration per thread, going by recent blocks. It calls all of them when a block runs longer than a quarter of its duration. Unmeasured songs start with every worker. Exports have no deadline and use every worker that saves time. | Working |
| Idle workers | `parallel.rs` | Workers park when the callback is done instead of spinning into the gap. | Working |
| Partial priority | `parallel.rs`, `realtime.rs` | Workers that get real-time priority are kept. Before, one refusal stopped all of them. | Working, no test |

The files are in `crates/daw-engine/src/`.

## 2. Current state and real screenshots

No interface change. The figures come from callbacks of 128 frames at 48 kHz, paced like a sound card, with 7 workers at real-time priority on an i7-10700F. Each track is a sine voice with EQ8 and a compressor. The values are the mean of two alternating rounds of 3,000 callbacks each.

| Tracks | One core only | 7 workers before | 7 workers now | Callback, 99th percentile, before / now |
| --- | --- | --- | --- | --- |
| 2 | 1.8% | 19.5% | 1.9% | 4.9% / 4.9% |
| 16 | 7.1% | 29.0% | 7.3% | 7.9% / 12.7% |
| 64 | 25.0% | 56.2% | 34.8% | 13.5% / 16.0% |
| 128 | 47.9% | 94.7% | 81.2% | 19.3% / 21.5% |

The first three columns are percent of one core. The last is percent of the time a callback may take. No callback was late in any of the runs with workers. Small songs now take longer per callback, with most of the time still free.

The benchmark was a throwaway program and is not in the repository.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Denormals, flushing off | `tests/denormals.rs` with the flush bits set to 0 | Failed as intended: 176,738 denormal samples in two seconds |
| Denormals, flushing on | Same test, with 0 and 3 workers | Passed, none |
| Engine tests | `test-local.py -p daw-engine --features test-gates` | 985 passed, 0 failed, in three parts to stay inside the storage limit |
| Allocation guard | `test-local.py -p daw-engine --release --test rt_no_alloc` | 99 passed, 0 failed |
| Clippy 1.97.0 | `-p daw-engine --all-targets --locked --features test-gates -- -D warnings` | Passed |
| Same sound on one core and on several | `tests/parallel_render.rs`, `tests/block_ramps.rs` | Passed, bit for bit |
| Audio output, laptops, other processors | | Not tested |

## 4. Known issues and limitations

- **Most desktops still refuse real-time priority through RTKit**, so playback there runs on one core at normal priority. RTKit asks for a limit on real-time processor time, and the kernel ends an app that exceeds it. A test program confirmed this: without an answer to the warning signal it was killed. A safe answer needs its own change and review.
- The deadline rule counts only the levels that can render on several threads.
- Output changes only below 1e-38, far under what any format stores.

## 5. What remains: next priorities

- P0: the RTKit limit with a proven answer to the warning, including plug-in workers, which inherit the limit.
- P1: show in Settings whether audio runs with real-time priority.

## 6. Git state and deliverables

- Branch `claude/rt-threads`, merged with `main` at `b3bee19`.
- Secret and privacy checks: read the diff. It has no secrets or private paths.

## 7. Next-agent handoff

`SHARES` in `parallel.rs` sets how much of a block one thread may fill. A larger number wakes workers sooner and costs more processor time.
