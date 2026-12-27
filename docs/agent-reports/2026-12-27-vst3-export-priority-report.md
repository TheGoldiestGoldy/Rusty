# Rusty Agent Report: 2026-12-27 / VST3 export priority

> **Status:** Implemented. Listening and sound hardware are not tested.
> **Workspace:** branch `claude/vst3-export-priority`, from `origin/main` at `74b8557`.
> **Agent and date:** Claude, 27 December 2026 UTC.

## 1. What I implemented

A VST3 worker asked for real-time priority on either transport, so an export competed with playback. It now asks only when it serves playback, as the CLAP worker does.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Worker priority | `worker_link.rs`, `vst3_stream.rs`, `clap_stream.rs` | One function, `raise_for_playback`, decides for both formats: shared memory, or `RUSTY_LIVE_WORKER` set by the live bridge | Working |
| Priority test | `studio_plugin_lifecycle_tests.rs`, `ci.yml` | A VST3 test checks live shared memory, live pipes and export; CI runs it | Test only |
| VST3 harness | `vst3_editor_playback.py` | Marks its workers live, as the app's bridge does | Test only |
| Docs | `AUDIO_ENGINE.md`, `CHANGELOG.md` | State the rule | Done |

## 2. Current state and real screenshots

No screen changed.

## 3. Verification

Code commit `d2fee80`.

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| New test on the old worker | `vst3_workers_have_real_time_priority_for_playback_only` | Failed as expected: the export's worker was real-time |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `rusty-cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Rust tests | `scripts/test-local.py` with `RUSTY_REQUIRE_LV2_TEST=1` | 3423 passed, 0 failed. The runner then exited 1 at its closing storage check, because other builds had filled the shared folder |
| Release allocation test | `rusty-cargo test -p daw-engine --release --locked --test rt_no_alloc` | 99 passed, 1 ignored. Run again after the storage check had stopped it from starting |
| Script tests, layout, licences | `unittest discover`, `check-source-layout.py`, `check-license-compliance.py` | Passed |
| VST3 priority test | Ignored test, run with the fixture and a gate folder | Passed |
| VST3 playback harness | `vst3_editor_playback.py`, pipes and shared memory | Passed |
| App launch/UI | | Not tested before merge |
| Audio output | | Not tested. No export was timed against playback |

## 4. Known issues and limitations

- The effect on playback during an export was not measured. The test shows the priority, not dropouts.
- The priority test returns early where the account may not use real-time priority, which may be so on the CI machines. It ran in full on this computer.
- `RUSTY_LIVE_WORKER` is set for every live worker. An LV2 worker ignores it.

## 5. What remains: next priorities

- P2, owner: export a song with a VST3 plug-in while playing it, and listen for dropouts.

## 6. Git state and deliverables

- Branch `claude/vst3-export-priority`. The pull request records the head, the review and the hosted checks.
- No screenshots. Logs stay on the owner's computer.
- I read the changes for private paths and secrets.

## 7. Next-agent handoff

`raise_for_playback` in `worker_link.rs` is the only place a CLAP or VST3 worker asks. The VST3 test plug-in refuses to save state without `RUSTY_VST3_TEST_GATE`.
