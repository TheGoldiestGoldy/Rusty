# Rusty agent report: 24 December 2026 / panics in multi-core rendering

> **Status:** Implemented. Physical listening not performed.
> **Agent:** Claude Code (Opus 5.6). Base `1a590d4d0f23`.

## 1. What I implemented

| Area | File | Change |
| --- | --- | --- |
| Render pool | `crates/daw-engine/src/parallel.rs` | A node that panics counts as done. When the level has finished, the panic continues on the audio thread. |
| Tests | `crates/daw-engine/tests/panic_guard.rs` | Three regressions for panics with a render pool. |

Two defects had one cause: a panicking node skipped the level's completion count.

- **Panic on a worker:** the audio thread waited forever. Live audio hung and an export never ended.
- **Panic on the audio thread:** the callback returned while a worker still rendered the graph. Dropping the engine then freed memory in use. The regression test crashed with SIGSEGV before the change.

Now the callback guard sees both. It outputs silence, sets the existing flag and the app offers **restart audio**. An export ends with its existing "worker disconnected" error.

## 2. Current state and real screenshots

No visible change, so no screenshots.

## 3. Verification

Each new test failed before the change (two timeouts, one SIGSEGV) and passes after it. The test binary passed 100 consecutive runs. `parallel_render` still matches single-core output bit for bit. Full gate results are in the pull request.

## 4. Known issues and limitations

- A node that never returns, rather than panicking, still stalls the callback.
- The realtime path gains one `catch_unwind` per node and one atomic swap per level. Neither allocates or locks unless a node panics.
- No sound card or listening test was run.

## 5. What remains

Nothing in this scope.

## 6. Git state

Branch `claude/render-worker-panic`. The pull request records the tested head.

## 7. Next-agent handoff

Any new work in `Shared::run` must reach `done.fetch_add`, whatever happens before it.
