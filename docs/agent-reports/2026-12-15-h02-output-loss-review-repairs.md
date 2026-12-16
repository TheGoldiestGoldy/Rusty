# H02 review repair handoff · 2026-12-15

**Writer checkpoint:** 2026-12-15 15:55 UTC · OpenCode (SubQ Savant 1.4 Free); usage, reset and effort unknown.

**State:** Third H02R repair round on `codex/h02-playback`. Source commit `30b67f90da4b1312cfc74cad622f0ef52f6c2ca4` (tree `ada8c0aa2c42db786545ffb735d85cc461386320`) is local; this report will be carried in a following documentation commit. The follow-up branch is not merged or installed; PR #177’s earlier head `aecde16` was merged by Johnny as merge commit `94197a2da8f403dfe4473ab08c0b8a9aef501378`.

## Branch and ownership

- Branch: `codex/h02-playback`
- Base/live main at owner merge: `1cc5785cb90b7d3ff12c4dade971572b93b80b84`; follow-up review base is merged H02 head `aecde16798c7d6156a745bd6affe0fde057e215c`
- Prior H02R head: `a114cf4b97f28af0a78412fbdc352251f1211684`, tree `dd3ec1fff5d815f167fcc29747529431a56391ba`
- Current source repair: `30b67f9`, parent `a114cf4`
- No hosted result exists for `30b67f9` yet.
- Coordinator remains paused/product-disabled. No other worktree, installed app or user project was changed.

## Independent verdict on aecde16

**REQUEST_CHANGES**, base `ef3a5f4`, head `aecde16`, tree `6956330`. Three P2 findings:

1. The scene acknowledgement and the capture cutoff were read at different instants, and a mid-capture scene boundary re-maps frames that were rendered under the old map.
2. A failed take publication is erased by a successful PulseAudio AUTO rate-change restart.
3. The JACK preview-attribution repair is unreachable, its naming does not take effect, and its regression cannot fail.

## Repairs in 4d25f15

1. **Scene cutoff consistency** (`studio_output.rs`, `studio_session_performance.rs`). Stream-loss finalization now reads the last completed project frame and the scene acknowledgement once, sets that cutoff directly, and applies a pending scene map only when the acknowledgement matches **and** the cutoff is past the scene boundary. A cutoff at or before the boundary was rendered entirely with the old map and keeps it. New regression `h02_output_loss_discards_acknowledged_scene_after_the_cutoff`; the acknowledged and unacknowledged cases still pass.
2. **Publication failure across restart** (`studio_audio_health.rs`). Before a Pulse AUTO rate-change restart, a publication error is taken aside and restored after the restart, combined with any restart error. New regression `h02_pulse_auto_watchdog_keeps_a_failed_publication_across_restart` forces an overlap publication failure and asserts the error survives a simulated successful reopen.
3. **JACK preview attribution removed** (`studio_factory.rs`, `Cargo.toml`, `driver.rs`, `driver_devices.rs` reverted to `9c2ddc3`). CPAL 0.18.2's Linux `default_host()` returns PipeWire, then PulseAudio, then ALSA; JACK is never the default (`~/.cargo/registry/src/*/cpal-0.18.2/src/platform/mod.rs:832-850`). `JackHost::output_device_with_name` only assigns the host name and then returns an already-created device whose client name was fixed at `Host::new` (`host/jack/mod.rs:44-58,82-85`, `host/jack/device.rs:75-83`), so the audition stream would still be `cpal_client_{pid}_out`. The added regression could not fail if the branch were deleted. The dead branch, the redundant `jack` feature declaration (`daw-engine/Cargo.toml:13` already enables it) and the preview-prefix export/test are therefore removed. The exact recovered patch remains preserved outside the tree at `/home/johnny/.local/state/rusty-launch/20261215.Ylmdti/H02-interrupted.patch` (SHA-256 `b4002ffc195f91296254c2e6e0dcd8c94d07016ddc7d295924a1cfc781d2d06d`) and was not reapplied.
   The remaining inventory protections are unchanged and tested: only `cpal_client_{pid}_{direction}` clients count, one unique new complete client is required, and foreign-PID or ambiguous clients fail closed.


## Third repair round in 30b67f9

The follow-up H02R returned REQUEST_CHANGES with one P2 and one P3.

- **Trace-end cutoff:** stream-loss finalization now prefers the trace’s acknowledged exclusive end (with a second atomic read to catch an end written during snapshot assembly) rather than the later live project clock. The pending scene map is compared to the same inclusive cutoff that `bounds()` publishes. Regression `h02_output_loss_uses_trace_end_when_clock_advanced_after_trace_end` covers an already-ended trace followed by a later project clock and acknowledged scene.
- **Sole candidate fail-closed coverage:** added `h02_sole_same_process_candidate_fails_closed_until_stereo_complete`; one same-process JACK client with only `out_0` is rejected, and the complete pair is accepted. The dead CPAL preview branch remains removed.

Focused UI H02 now passes 9/9; focused engine H02 passes 3/3 (+1 ignored).

## Verification on 30b67f9

| Check | Command / result |
| --- | --- |
| Rust format | `rusty-cargo +1.97.0 fmt --all -- --check` — exit 0 |
| Diff whitespace | `git diff --check aecde16...` — exit 0 |
| Focused engine H02 | `-p daw-engine h02_` — 3 passed, 0 failed, 1 ignored (including sole-candidate incomplete-pair coverage) |
| Focused UI H02 | `-p daw-ui h02_` — 9 passed, 0 failed (including the trace-end cutoff regression) |
| Strict Clippy | `-p daw-engine -p daw-ui --all-targets -- -D warnings` — exit 0 |
| Scripts | `python3 -m unittest discover -s scripts/tests` — 25 passed |
| Licences | `python3 scripts/check-license-compliance.py` — passed |
| Notices | `python3 scripts/generate-third-party-notices.py --check` — passed |
| Engine package suite | Not rerun after the revert. Reused evidence: 484/0/6 ran at `aecde16`; the reverted driver source is byte-identical to `9c2ddc3`, where the package suite passed 483/0/6 and the debug RT target 76/1. |
| Full UI suite | **No passing result.** An earlier run attempted the host default ALSA PCM and was interrupted (exit 130) with no summary. Do not rerun without an isolated environment. |
| Workspace/release/route/hardware | Not run on this candidate: 55.71/60 GB storage and busy AIR. No hardware, listening, latency or real device-loss test. |

## Final H02R recheck

The independent read-only recheck **APPROVED** source `30b67f90da4b1312cfc74cad622f0ef52f6c2ca4` at follow-up head `d72593b6107907ab70246526399f46233d475b9f` (tree `b092d7bf60027a3ffb43dbedb2d4fbe62141e21d`), base merged H02 source `aecde16798c7d6156a745bd6affe0fde057e215c` (tree `695633006a90e58450f34dd204adf887a620c016`). It confirmed the trace-end cutoff repair and sole-candidate regression, and found no blocking issue. Hardware, listening, full workspace/release, route and hosted checks on the follow-up remain unverified.

## Found, not fixed

- **Mid-capture scene conversion is single-map.** `publish_arrangement_performance` converts the whole captured span with the current tempo map (`tick_at_frame` at `studio_clip_management.rs:492`, `tick_to_frame` at `studio.rs:4505`). If a tempo/meter scene changes inside a take, frames before the boundary are re-mapped. The same conversion is used by the normal Session-to-Arrangement path, so this predates and extends beyond H02's bounded stream-loss repair; a piecewise conversion would be a separate change.
- Loop-enabled recording still stalls at 0.00 s (reproduced on installed main and the candidate; separate issue).
- The Playback mockup asks the JACK driver to identify the connected server; the UI shows the driver plus peer labels but no server name (design gap).
- `restart_stream` can refuse a MIDI take with timing and leave `playing` true without a stall message on the rate-change path (pre-existing, untested).

## Storage, safety and next action

Storage guard reported **55.71/60 GB** before and after this round; no Cargo growth beyond the shared target and no cleanup/archive/removal. No live audio was launched; no `/dev/snd`, audio server, AIR/PCH interface, system route or user project was touched.

**Next agent:** commit the updated report, push `30b67f9` plus its documentation commit to `codex/h02-playback`, then send the exact new head to the same independent reviewer for recheck. Do not merge or install; hardware/listening remains deferred while AIR is busy.
