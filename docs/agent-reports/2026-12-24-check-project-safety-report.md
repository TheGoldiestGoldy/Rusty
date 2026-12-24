# Rustie Agent Report: 2026-12-24 / check-project and unsafe safety notes

> **Status:** Implemented. All 39 unsafe sites in the six files are documented after the first review.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/check-project`
> **Agent and date:** Rusty writer agent (Haiku 5.5), 24 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| `--check-project` | `crates/daw-ui/src/main.rs` | Loads through `daw_core::load_project_bytes` instead of raw serde. Keeps the extension, validation and decode checks and messages. Read-only. | Working, tested |
| Media paths | `crates/daw-ui/src/project_media.rs`, `studio.rs` | Moved the app's frozen-audio and media resolution into `resolve_opened_paths`. The app open path and the check both call it. | Working, tested |
| Unsafe notes | six files named in the task (`render-previews.rs`, `driver_pipewire.rs`, `live_shm.rs`, `clap_stream.rs`, `lv2_host.rs`, `stretch/lib.rs`) | `// SAFETY:` notes naming the invariant. Comment-only, except `g_sink` in `shim.cpp`, which is now thread-local. | 39 of 39 sites documented |
| Layout check | `scripts/check-source-layout.py`, `scripts/tests/test_source_layout.py`, `AGENTS.md` | Fails for an unsafe block or impl with no `SAFETY` word in the 5 lines above. Exact per-file allowance. | Working, 13 tests pass |
| Changelog | `CHANGELOG.md` | One line for the user-visible check change. | Done |

`studio_live_plugins.rs` was not edited. Its 4 sites sit in the allowance.

## 2. Current state and real screenshots

Not UI work. No screenshots. Observed: the check tests load every historical fixture through the app's loading step and refuse a file with an out-of-range number.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `rusty-cargo clippy -p daw-ui -p daw-engine -p daw-plugin-host -p daw-stretch --all-targets --locked -- -D warnings` | Passed (exit 0) |
| Check tests (red then green) | `test-local.py -p daw-ui -- check_project_tests` | Red: 2 of 3 failed on the old parse. Green: 3 passed. |
| Media tests | `test-local.py -p daw-ui -- project_media` | 18 passed |
| Layout tests | `python3 -m unittest discover -s scripts/tests -p test_source_layout.py` | 13 passed |
| Layout check | `python3 scripts/check-source-layout.py` | Source layout is fine |
| App launch/UI | not run | Not tested |
| Audio output | not run | Not tested |

Order note: the layout check code was written before its tests. I did not watch the new tests fail against the old code.

## 4. Known issues and limitations

- **Fixed after review:**
  - `clap_stream.rs`: the two remaining `PluginEntry::load` calls run only in the supervised child process, as the first one does, and now say so.
  - `daw-stretch`: `ss_probe_allocate_once` wrote a shared global, so two threads could race. It exists only behind the test feature `alloc-probe`. The pointer is now thread-local.
- **Repo-wide scan found more undocumented sites outside the six named files.** They are in the allowance with exact counts, not edited: `daw-engine/tests/pipewire_duplex.rs` (4), `daw-ui/src/studio_factory_tests.rs` (1), and the test-fixture crates `daw-plugin-host/tests/fixtures/rusty-test-clap` (33) and `rusty-test-vst3` (14). Also `scripts/dynamics370/rt_guard.rs` (3) is outside `crates/`, so the check does not scan it.
- **Counts differ from the brief.** I used blocks and impls only, 5-line window. That gives 39 sites in the six files (brief sums to 34). The difference is not reproduced by any single window I tried.
- **Read-only newer files.** A file saved by a newer Rusty opens read-only in the app. The check still reports it valid. Not changed; open question.
- **Relative media paths** are resolved by the shared function. No test exercises a relative audio path; it is covered by the shared code path, not a direct test.
- Build note: `test-local.py` prints "Cleanup review required; preserve all unique work." on each run. Not investigated.

## 5. What remains: next priorities

- P1: Document the sites that still have an allowance. Accept: `UNSAFE_UNDOCUMENTED` is empty.
- P1: Document the test-fixture and `pipewire_duplex.rs` sites, then lower their allowance counts.
- P2: Decide whether `--check-project` should report read-only newer files.

## 6. Git state and deliverables

- Branch and HEAD: `claude/check-project` at `8bd5acfa11cd`
- Committed: Yes. Pushed: see the final message.
- Changed files: `crates/daw-ui/src/main.rs`, `crates/daw-ui/src/project_media.rs`, `crates/daw-ui/src/studio.rs`, `crates/daw-engine/src/bin/render-previews.rs`, `crates/daw-engine/src/driver_pipewire.rs`, `crates/daw-engine/src/live_shm.rs`, `crates/daw-plugin-host/src/clap_stream.rs`, `crates/daw-plugin-host/src/lv2_host.rs`, `crates/daw-stretch/src/lib.rs`, `crates/daw-stretch/src/shim.cpp`, `scripts/check-source-layout.py`, `scripts/tests/test_source_layout.py`, `AGENTS.md`, `CHANGELOG.md`, this report.
- Secret/privacy checks: no credentials touched. Test files are copies under the system temp folder, not user projects.

## 7. Next-agent handoff

Read `scripts/check-source-layout.py` (`UNSAFE_UNDOCUMENTED`) first. Lower a count only when you document a site. Do not raise a count.
