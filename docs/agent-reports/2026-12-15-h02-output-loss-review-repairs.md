# H02 review repair handoff · 2026-12-15

**Writer checkpoint:** 2026-12-15 04:05 UTC · OpenCode (SubQ Savant 1.4 Free); usage, reset and effort unknown.

**State:** Second independent-review repair round on `codex/h02-playback`. Source commit `4d25f159a2d1de0b3bf222e5849aa10d3e4c0e2c` (tree `8b766b298a2011c1eaa86b2309de1ef06c710285`) is local; this report is carried in a following documentation commit. Not re-reviewed yet. PR #177 remains open/draft: not merged, installed or owner-accepted.

## Branch and ownership

- Branch: `codex/h02-playback`
- Base/live main: `ef3a5f4ea3955ba31030ac4ddd219b6ea3a9186f`
- Head reviewed by the independent H02R reviewer: `aecde16798c7d6156a745bd6affe0fde057e215c`, tree `695633006a90e58450f34dd204adf887a620c016`
- Current source repair: `4d25f15`, parent `aecde16`
- PR #177 was open/draft. Hosted CI on `aecde16` passed all eight checks. No hosted result exists for `4d25f15` yet.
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

## Verification on 4d25f15

| Check | Command / result |
| --- | --- |
| Rust format | `rusty-cargo +1.97.0 fmt --all -- --check` — exit 0 |
| Diff whitespace | `git diff --check ef3a5f4...` — exit 0 |
| Focused engine H02 | `-p daw-engine h02_` — 2 passed, 0 failed, 1 ignored (isolated fallback) |
| Focused UI H02 | `-p daw-ui h02_` — 8 passed, 0 failed (six inherited plus the two new regressions) |
| Strict Clippy | `-p daw-engine -p daw-ui --all-targets -- -D warnings` — exit 0 |
| Scripts | `python3 -m unittest discover -s scripts/tests` — 25 passed |
| Licences | `python3 scripts/check-license-compliance.py` — passed |
| Notices | `python3 scripts/generate-third-party-notices.py --check` — passed |
| Engine package suite | Not rerun after the revert. Reused evidence: 484/0/6 ran at `aecde16`; the reverted driver source is byte-identical to `9c2ddc3`, where the package suite passed 483/0/6 and the debug RT target 76/1. |
| Full UI suite | **No passing result.** An earlier run attempted the host default ALSA PCM and was interrupted (exit 130) with no summary. Do not rerun without an isolated environment. |
| Workspace/release/route/hardware | Not run on this candidate: 55.71/60 GB storage and busy AIR. No hardware, listening, latency or real device-loss test. |

## Found, not fixed

- **Mid-capture scene conversion is single-map.** `publish_arrangement_performance` converts the whole captured span with the current tempo map (`tick_at_frame` at `studio_clip_management.rs:492`, `tick_to_frame` at `studio.rs:4505`). If a tempo/meter scene changes inside a take, frames before the boundary are re-mapped. The same conversion is used by the normal Session-to-Arrangement path, so this predates and extends beyond H02's bounded stream-loss repair; a piecewise conversion would be a separate change.
- Loop-enabled recording still stalls at 0.00 s (reproduced on installed main and the candidate; separate issue).
- The Playback mockup asks the JACK driver to identify the connected server; the UI shows the driver plus peer labels but no server name (design gap).
- `restart_stream` can refuse a MIDI take with timing and leave `playing` true without a stall message on the rate-change path (pre-existing, untested).

## Storage, safety and next action

Storage guard reported **55.71/60 GB** before and after this round; no Cargo growth beyond the shared target and no cleanup/archive/removal. No live audio was launched; no `/dev/snd`, audio server, AIR/PCH interface, system route or user project was touched.

**Next agent:** push `4d25f15` plus this report, update PR #177, and send the exact new head back to the same independent reviewer for recheck. Do not merge or install; hardware/listening remains deferred while AIR is busy.
