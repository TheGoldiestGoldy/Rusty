# Rustie Agent Report: 2026-12-25 / two tests that failed only in full runs

> **Status:** Implemented. Test and test-runner changes only.
> **Workspace:** `Rusty-wt/flaky-last`
> **Agent and date:** Claude Sonnet 5.6, 2026-12-25

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Preview lock test | `crates/daw-engine/tests/preview_cli.rs` | The two writers held at a gate re-render one pack (`--pack ganjo`), not two. The 10 s limit is unchanged. | Working |
| Test runner | `scripts/test-local.py`, `scripts/tests/test_test_local.py` | `warp_16_voice_workload` runs after the other test programs, with none beside it. | Working |

## 2. Current state and real screenshots

No interface change. Root causes, on a 16-thread machine with 48 busy loops of my own:

- Preview: failed 6 of 8 runs, always "first renderer did not reach gate". One unoptimized render of both packs takes about 5.3 s of one core when idle (2.2 s for `ganjo` alone), against a 10 s limit.
- Warp: worker underruns (15488; with 160 loops up to 7801920). Idle, each of the two warp workers uses about 29% of a core and the callback thread about 39%. When the threads get less than that, the workers fall behind. The test measures real-time throughput, so it needs the processor time it measures. I found no product fault behind it.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `rusty-cargo fmt --all` | Passed |
| Rust tests | `test-local.py -p daw-engine -- sixteen_mapped`, then `-- concurrent_writer` | 1 passed / 0 failed, each |
| Under load | the preview test 8 times with 48 busy loops | 8 passed (before: 2 of 8) |
| Python tests | `python3 -m unittest discover -s scripts/tests` | 77 passed; the new test failed before the runner change |
| Clippy | `-p daw-engine --all-targets -D warnings` | Passed |
| Source layout | `check-source-layout.py` | Passed |
| Release | not run | Not run |
| App launch/UI | not needed | Not tested |
| Audio output | not needed | Not tested |

## 4. Known issues and limitations

- Both tests still depend on wall-clock time. Enough outside load (another program's build, for example) can still fail either one. The warp test still fails under the load above when run directly; only the runner keeps other test programs away from it.
- The full workspace run was not repeated. I did not see the original full-run messages, so "same failure" rests on reproduction under load.
- Seen while reading, not reproduced: `render-previews` checks the existing manifest before it takes the writer lock, so a second writer could read files while the first is publishing changed audio.

## 5. What remains: next priorities

P2: a test that holds the first writer between audio install and manifest install with changed audio, to confirm or rule out the point above.

## 6. Git state and deliverables

- Branch and HEAD: `claude/flaky-last`, based on `45e96cd`
- Committed: Yes. Pushed: Yes.
- Changed files: the three in section 1 and this report.
- New artifacts/screenshots: none.
- Secret/privacy checks: read the diff; no private data.

## 7. Next-agent handoff

Reproduce by running the built test program while busy loops occupy about three times the processor threads.
