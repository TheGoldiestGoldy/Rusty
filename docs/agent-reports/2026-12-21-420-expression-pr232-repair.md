# Rusty Agent Report: 2026-12-21 / Queue 10 PR #232 repair

> **Status:** Fourth independent-review repair committed and pushed to draft PR #232 branch; no merge, install, or new review started.
> **Worktree:** `/home/johnny/.codex/worktrees/rusty75-420-validation/Rustie`
> **Branch:** `codex/420-expression-complete`
> **Tested source:** `a0416b0e30168f0cd95c17100e885d0a3fc7b69e`, tree `88ec96443ef762e10d3a3ca5427122a75528fe3c`
> **Merged base:** live main `9c204a4a989c7e8ba33f29a05b127686c8ef770a` (Queue 06 PR #234)
> **Parent chain preserved:** `cb47905` repair findings → `fb981fc` merge (main `eb27342` into PR branch) → `c501381` first repair → `4ba6821` first repair report → `1a07073` second repair (base main `f701c55055164832e9f74d65a53e01ee02f56b18`) → `3e1bf15` second repair report → `1b77395` third repair (F1–F5) → `c202d1a` merge main `9c204a4` → `fa56054` merged gate checks → `88bf518` third repair report → `c7025e0` fourth repair (F1–F7) → `a0416b0` Clippy test lint

## 1. What I implemented

The six independent-review findings were already addressed in `cb47905`; this commit integrates the preserved uncommitted model/test refinement and fixes two remaining gaps on the merged candidate:

- `crates/daw-core/src/model.rs`: member-channel expression emits neutral pitch (8192), timbre (64) and pressure (0) at note onset when a curve is missing **or starts after onset**; added regression covering neutral member emission, master-channel legacy behavior, delayed curves, and bounded `push_note_expression_point` endpoint replacement.
- `crates/daw-engine/src/live_plugin.rs`: controller-event dedup now treats pitch bend as channel-only identity and compares the full 14-bit value, so a returning bend `A,B,A` at the same frame is not dropped; added regression. This complements `cb47905`'s bounded full-zone packet path (`MEMBER_REST_CONTROLLERS`, 206 events < 255 capacity).
- `crates/daw-ui/src/studio_beat_fx.rs`: added `expression: None` to four `MidiNote` test initializers introduced by merging main `#228`, restoring `daw-ui` compilation.

## 2. Six review dispositions

| Finding | Disposition | Evidence / focused regressions |
| --- | --- | --- |
| 1 HIGH full-zone overflow after seek | Addressed in `cb47905` + dedup refinement | `graph.rs` trims member rest controllers and dedups identical frame events; `full_zone_member_expression_seek_fits_worker_midi_packet` asserts 206 events, 0 missed blocks, 15 note-ons, 1 panic; `duplicate_controller_dedup_preserves_a_returning_pitch_bend` passes. |
| 2 HIGH recording/SMF can be unsaveable | Addressed | `push_note_expression_point` enforces non-negative strictly increasing ticks and 16,384-point bound; take/SMF note-off crop to duration; `member_expression_emits_neutral_missing_curves_and_push_bounds_points`, `import_bounds_expression_curve_to_schema_limit`, `recording_bounds_expression_curve_and_project_saves` pass. |
| 3 HIGH retrospective capture uses future snapshots | Addressed | `studio_midi_capture.rs` no longer seeds live `mpe_*` snapshots into reconstructed take; `studio_midi_input.rs` gates snapshot/take updates on `routed.delivered`; `recent_capture_records_member_expression_and_requires_mpe_opt_in` and `active_midi_take_records_member_expression_through_routed_input` pass. |
| 4 HIGH Glue deletes member notes / expression | Addressed | `note_tools.rs` matches channel identity, merges/rebase curves via bounded helper and crops; `glue_preserves_member_channels_and_merges_same_channel_expression` passes (independent channels preserved, same-channel overlap curves merged). |
| 5 HIGH CLAP Session switching loses bend range | Addressed | `clap_stream.rs::reset_expression` preserves configured `bend_range` across Panic/ChannelPanic/CC121; `panic_channel_panic_and_cc121_preserve_configured_member_bend_range` and real fixture `note_dialect_clap_panic_preserves_configured_bend_range_on_both_transports` pass; `studio_rack_plugins.rs` applies range after live rack instrument adoption. |
| 6 MEDIUM Arrangement member CC74 rest wrong | Addressed | `arrangement_schedule.rs::rest_command` returns 64 for member-channel CC74; `member_cc74_rests_at_neutral_brightness_not_zero` passes (master channel unchanged); neutral onset emission covers delayed curves. |

## 3. Verification (tested source `c501381`, tree `73402f70…`)

Logs: `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/master-plan-75-2026-12-19/420-worker/expression-validation-evidence/repair-final-*.log`.

- `rusty-cargo +1.97.0` (private `cargo-rusty420` shim touching crate roots under the shared lock; private XDG/audio env from `420-env.sh`, `RUST_MIN_STACK=16M`, `RUSTY_TEST_CLAP` private fixture `aea279a1…`):
  - `test --workspace --locked` under `xvfb-run -a`: **2,437 passed, 0 failed, 53 ignored across 43 test binaries** (`repair-final-workspace.log`; Xvfb error file 0 bytes).
  - `test -p daw-engine --release --locked --test rt_no_alloc`: **86 passed, 0 failed, 1 ignored** (`repair-final-rt-release.log`).
  - `clippy --workspace --all-targets --locked -- -D warnings`: **exit 0** (`repair-final-clippy.log`).
  - `fmt --all -- --check`: **exit 0** (`repair-final-fmt-check.log`).
  - Focused logs: core lib **296/0**, engine lib **568/0/10 ignored**, UI `expression` **8/0**, plugin-host bin **30/0**, real fixture `stream_params` **13/0/1 ignored**.
  - Clock included: engine `midi_clock` **4/0**; UI `midi_clock_out` 2 passed / 1 ignored.
- Real VST3 fixture `vst3_editor_playback.py --worker <fresh c501381 debug daw-plugin-host> --target-dir <private>`: **pipe exit 0** and **`--shared` exit 0**; DualComponent + SingleComponent effect/instrument all checks including member-channel pitch/pressure/CC74 isolation, 0 late / 0 substituted, Xvfb error files 0 bytes (`repair-final-vst3-pipe.log`, `repair-final-vst3-shared.log`).
- `scripts/check-license-compliance.py`: pass; `generate-third-party-notices.py --check`: pass (empty); script unit tests: **28 passed** (`repair-final-license.log`, `repair-final-notices.log`, `repair-final-scripts-tests.log`); `git diff --check`: clean.
- Shared-target note: initial `rusty-cargo` runs reused artifacts built by another worktree (missing `expression` / stale plugin-host), producing false failures. Final logs above are from forced clean rebuilds under the shared build lock; no product defect remains from those runs.

## 4. Known limitations and remaining gates

- Preserved original checkout `/home/johnny/.codex/worktrees/rusty75-420/Rustie` untouched (54 dirty entries, HEAD `a25ab654…`).
- No merge, install, or independent review started from this takeover; coordinator review of pushed head, hosted CI, merge from current main, matched install/smoke, physical MPE/clock/listening and deferred Link remain open.
- Existing shared-target cross-worktree artifact collision is an environment limitation; use locked fresh invalidation (or isolated target) for future gates.

## 5. Files changed

- `crates/daw-core/src/model.rs`, `crates/daw-engine/src/live_plugin.rs`, `crates/daw-ui/src/studio_beat_fx.rs`
- This report.
- Queue 10 handoff files updated outside this repo under `/home/johnny/Desktop/Rustie-launch-plan/`.

## 6. Second independent review — seven findings on 4ba6821 (tested source 1a07073)

Tested source: `1a07073d28ed330223d8889ee66692d24357204a`, tree `6caeaaaad2295c3f3ab88a71699d5813bfa1d5f1`. Red-first regressions were added and run failing before fixes (`repair-red-focused.log`), then passed on the candidate (`repair-7fix-*.log`).

| Finding | Disposition | Regression/evidence |
| --- | --- | --- |
| R1 HIGH full-zone seek overflow at note boundary | Fixed | `ArrangementSequencer::restore_state` and `ArrangementSchedule` active note/pressure chase now exclude note-offs ending at the seek frame; `full_zone_boundary_seek_bounds_chase_and_does_not_resurrect_ending_notes` passes with **251 events**, 0 missed blocks, 0 old note-ons, 15 new note-ons; `chase_does_not_restrike_notes_ending_at_the_target_frame` passes. |
| R2 HIGH Session startup loses RPN bend range | Fixed | `LivePluginEffect` tracks RPN selection/configured range per channel and re-queues it after graph-reset Panic and before reset rests; `session_graph_reset_preserves_configured_bend_range_before_first_member_bend` passes; real CLAP fixture `session_start_reset_and_clip_switch_keep_both_half_scale_bends_on_both_transports` passes on both pipe and shared-memory transports with both half-scale bends at +6 semitones. |
| R3 HIGH ordinary MIDI import loses controller data | Fixed | `Builder` keeps candidate lanes for nonzero-channel bend/pressure/CC74 and treats curves as note-owned only when a gesture attaches to a held member note; otherwise notes drop snapshots and lanes remain. `import_keeps_ordinary_nonzero_channel_controller_data` and `import_keeps_ordinary_pre_note_controller_lanes_without_expression` pass; existing expression round-trips pass. |
| R4 HIGH live recording inherits stale expression across routes | Fixed | Studio snapshots carry route owner `(node, port)` and reset on route change, disconnect/release, playback routing reset, and selected-node changes; take seeding only uses snapshots owned by the take track. `live_expression_snapshots_reset_on_disconnect_and_route_change` passes. |
| R5 MEDIUM Glue leaks/ramps missing or delayed member curves | Fixed | Glue rejects merges when a non-empty first curve cannot safely merge with a missing or delayed second curve (explicit boundary semantics; safe neutral-first + delayed-second case still merges). `glue_rejects_missing_and_delayed_member_curves_that_would_leak_expression` passes; existing explicit-curve Glue test passes. |
| R6 MEDIUM controller dedup crosses reset barriers | Fixed | Dedup scan stops at global Panic, same-channel ChannelPanic and same-channel CC121 reset; `duplicate_controller_dedup_stops_at_reset_barriers` covers no-barrier dedup plus all three barriers and passes. |
| R7 MEDIUM recovered Session MIDI writes wrong bend range | Fixed | `save_unplaced_midi_take` uses the recorded project track's `pitch_bend_range` (default fallback only if track is gone); `session_recovered_midi_take_keeps_recorded_track_bend_range` passes with range 12 and member expression preserved. |

**Latest verification (`1a07073`, tree `6caeaaaad…`):**
- `rusty-cargo +1.97.0` under shared lock with fresh crate invalidation/private XDG+audio env under `xvfb-run -a`:
  - workspace: **2,447 passed / 0 failed / 53 ignored** across 43 test summaries; Xvfb error file 0 bytes (`repair-7fix-workspace.log`).
  - release `rt_no_alloc`: **86 passed / 0 failed / 1 ignored** (`repair-7fix-clippy-release-build.log`).
  - strict workspace Clippy `--workspace --all-targets -- -D warnings`: exit 0; fmt `--all -- --check`: exit 0.
  - focused: core lib **299/0**; UI `expression` **9/0**; plugin-host bin **30/0**; CLAP fixture `stream_params` **14/0/1 ignored**; clock engine **4/0** and UI **2 pass/1 ignored**.
- Real VST3 fixture against fresh debug worker `f636c0a97044635729dc7f451e3eec5857509ae1d83240af18b9bf482b973177`: pipe exit 0 and `--shared` exit 0; Dual+Single checks including member-channel isolation, 0 late/0 substituted; Xvfb error files 0 bytes (`repair-7fix-vst3-*.log`).
- `scripts/check-license-compliance.py` pass, notices check empty, 28 script unit tests pass, `git diff --check` clean (`repair-7fix-license.log`, `-notices.log`, `-scripts.log`).
- Preserved original checkout untouched (`a25ab65…`, 54 dirty entries); Queue06-owned `studio_devices.rs`, `studio_factory.rs`, `studio_library_dnd.rs` untouched; no merge/install/new review.

## 7. Third independent review — five findings on 3e1bf15 (tested source fa56054)

Reviewed prior head `3e1bf1597c473b5acce85612d8edb9d07b691ddc` (tree `4e2b2e513006a177eedbc6867634d4c9121fae4f`) against main `9c204a4a989c7e8ba33f29a05b127686c8ef770a` (Queue 06 PR #234). Red-first regressions were added and failed before fixes (`repair-f1-f5-red.log`: core 299 passed / 2 failed, engine production seek failed with missed blocks 15 vs 0, and three UI tests failed). Final tested source merges main cleanly at `c202d1a` and adds the merged gate fixes in `fa56054` (test expectation/formatting and expression snapshot type alias).

| Finding | Disposition | Regression/evidence |
| --- | --- | --- |
| F1 HIGH production Arrangement full-zone seek overflows | Fixed | `AudioGraph::reset` now passes `restore_midi_setup = self.sequencer.is_none()` through `EffectRack::reset_with_midi_setup`/`EffectUnit::reset_with_midi_setup`/`LivePluginEffect::reset_with_midi_setup`: Arrangement relies on its sequencer setup chase only, while Session keeps reset re-queueing. `production_arrangement_full_zone_onset_and_boundary_seeks_fit_worker` configures all 16 channels on the real node before build and keeps Arrangement setup; both seeks pass with **206** initial / **251** boundary events, **0 missed blocks**, 15 intended onsets and only the reset panic. |
| F2 HIGH mixed ordinary MIDI loses unowned controllers | Fixed | `midi_file.rs` tracks per-curve note expression use and attaches nonzero-channel bend/pressure/CC74 to note curves only while a held note owns them; otherwise events stay in ordinary controller lanes. `finish` drops pre-note snapshots only when no gesture attached. `import_preserves_mixed_owned_and_unowned_controller_events` imports and re-exports owned gestures plus unowned pitch/CC74/pressure before, between and after notes; lane points remain exact, unowned values survive export, and each owned gesture exports exactly once. |
| F3 HIGH active recording inherits expression across input ports | Fixed | `MidiTake` stores per-channel input-port ownership (`mpe_port`); `prepare_expression_port` neutralizes a channel on port change and adopts the first owner; `note_on_from_port` applies to both Arrangement and Session; take seeding carries the stored route port. `active_midi_take_separates_expression_by_input_port` runs both Arrangement and Session: port A bend 10000 is preserved for port A's pre-note gesture, while port B's new note starts neutral at 8192/0/64. |
| F4 HIGH delivered CC121 resets not recorded | Fixed | Delivered CC121 resets Studio snapshots and calls `MidiTake::reset_member_expression`, which neutralizes snapshots and appends neutral pitch 8192, pressure 0, timbre 64 points to already-held member notes; retrospective capture mirrors the same reset for CC121 and panic/channel-panic. `delivered_cc121_resets_routed_recording_expression` and `retrospective_capture_cc121_resets_member_expression` verify held-note endpoints and neutral new-note curves. |
| F5 MEDIUM Glue changes earlier explicit pitch trajectory | Fixed | `glued_curve_mergeable` now checks offset-aware join compatibility: both explicit curves must start at onset, no first-curve point may pass the join, and the first curve's rendered value at the join must equal the second onset value (`expression_value_at`). Otherwise Glue leaves notes unchanged. `glue_rejects_explicit_curves_that_change_pre_join_trajectory` verifies rejection and pre-join `events()` sample equality for a compatible merge; the existing explicit-curve test now uses compatible endpoint 9000 and checks pre-join samples. |

Also corrected the reviewed `stream_params.rs` Session test ordering so graph-reset Panic precedes RPN setup, matching the real reset sequence.

**Final verification (`fa56054`, tree `d5923570…`):**
- `rusty-cargo +1.97.0` under shared lock with fresh crate invalidation/private XDG+audio env under `xvfb-run -a`, private CLAP fixture `aea279a1…`:
  - workspace: **2,457 passed / 0 failed / 53 ignored across 43 test summaries**; Xvfb errors 0 bytes (`repair-f1-f5-final-workspace.log`, `repair-f1-f5-final-xvfb-workspace.log`).
  - strict workspace Clippy `--workspace --all-targets --locked -- -D warnings`: exit 0; release `test -p daw-engine --release --locked --test rt_no_alloc`: **86 passed / 0 failed / 1 ignored**; `build -p daw-plugin-host --locked` exit 0; `fmt --all -- --check` exit 0 (`repair-f1-f5-final-gates.log`).
  - all F1–F5 regressions plus existing Session/boundary/setup regressions present and passing in workspace log (`repair-f1-f5-final-workspace.log`).
- Real VST3 fixture against fresh debug worker SHA-256 `4578f28c2c631bec0505a63b33ec3a99f54a2e28607c8f899534ccc06775f6ee`: pipe and `--shared` both exit 0; DualComponent and SingleComponent effect/instrument 0 late / 0 substituted and member-channel pitch/pressure/CC74 isolation passed; Xvfb error files 0 bytes (`repair-f1-f5-final-vst3-pipe.log`, `repair-f1-f5-final-vst3-shared.log`).
- `scripts/check-license-compliance.py` pass; `scripts/generate-third-party-notices.py --check` exit 0 with empty log; script tests **28 passed**; `git diff --check` empty (`repair-f1-f5-final-license.log`, `-notices.log`, `-scripts.log`, `-diffcheck.log`).
- Queue06-owned `studio_devices.rs`, `studio_factory.rs`, `studio_library_dnd.rs` are identical to `origin/main` (only merged from main); preserved original expression checkout `a25ab654…` / 54 dirty entries untouched; storage 64.01 GB / 70 GB. No merge, install or independent approval performed; fresh exact-head Astra review, hosted CI, matched install/smoke and physical/owner gates remain.

## 8. Fourth independent review — seven findings on 88bf518 (tested source a0416b0)

Reviewed prior head `88bf5182c6048453985c8eba27f79672ca46ffa6` (tree `cfb842db71c08752a6770b1033c67fe5ecc6845e`) against live main `9c204a4a989c7e8ba33f29a05b127686c8ef770a`. Red-first regressions (`repair-4th-red.log`) failed all ten new/expanded tests before implementation: core 2, engine 3, UI 5. Final tested source is `a0416b0e30168f0cd95c17100e885d0a3fc7b69e` (tree `88ec96443ef762e10d3a3ca5427122a75528fe3c`), including the Clippy test-lint follow-up to `c7025e0e`.

| Finding | Disposition | Regression/evidence |
| --- | --- | --- |
| F1 HIGH pre-boundary full-zone seek overflow | Fixed | `LivePluginEffect` marks graph-reset controller rests during the reset window and compacts superseded same-offset rests in-place only when a packet would exceed capacity, preserving ordinary same-offset sequences (RPN selection and returning bends) and historical seek counts. `production_arrangement_pre_boundary_seeks_stay_within_worker_capacity` seeks every frame `113..=239`, checks zero missed blocks, one reset panic, packet within capacity, 15 old + 15 new onsets and exact old/new expression events at their offsets. Existing onset/boundary regressions retain 206/251 events. |
| F2 HIGH mixed MIDI timing/channel corruption | Fixed | `ControllerLane.start_at_first` prevents imported lanes from synthesizing tick-0 values before their first event; `MidiClip.midi_channel` preserves the imported channel; importer length includes the final instantaneous controller tick (`+1`) so it is inside the clip; export uses per-clip channel/event ticks; Arrangement and Session scheduling use the imported channel and actual frames. Core regression now removes the ProgramChange padding, asserts `length_ticks == 471`, exact ticks 290/450/280/470 on channel 2, no tick-0 pitch bend, no padding message and no duplicated owned events; UI regression verifies imported events schedule at ticks 290/310/470 on channel 2 and the note at tick 0 on channel 2. |
| F3 HIGH recording expression crosses input ports | Fixed | `MidiTake` keeps independent per-port member snapshots (`port_states`) and per-note port ownership; `member_expression_from_port` and `reset_member_expression_from_port` apply only to notes owned by the sending port, while returning to a port restores its own snapshot. `CapturedMidi` carries the input port and retrospective capture replays notes, gestures, resets and panics per port. Regressions cover interleaved A/B held notes in Arrangement and Session (independent bends, resets, CC74/pressure and return to each port) plus retrospective two-port capture. |
| F4 HIGH CC121 ramps before reset | Fixed | `MidiTake::append_curve_reset` anchors the old value at `reset_tick - 1` before writing neutral at the reset tick, and `push_note_expression_point` now retains equal-value points at different ticks so the hold anchor survives. Routed and retrospective CC121 regressions inspect rendered expression events: every pre-reset value remains the original value (no intermediate ramp) and the reset happens exactly at the reset tick. |
| F5 HIGH native SYN-1 loses configured bend range on reset | Fixed | Native `MdaJx10` now resets member expression via a helper that preserves `member_bend_range`, clears snapshots/RPN/voice pressure, and handles ChannelPanic (`CC120/123`) reset plus voice release; global panic also preserves range. Native regression verifies neutral snapshots and half-up tuning at configured 12-semitone range after CC121, ChannelPanic and global panic; CLAP streaming regression now also asserts the neutral CC121 tuning event alongside existing panic/range coverage. |
| F6 HIGH ordinary non-MPE SYN-1 controls lost | Fixed | Nonzero-channel SYN-1 CC handling forwards all non-expression controllers (including sustain CC64, modulation CC1, volume CC7) to the legacy `control_change` handlers and forwards program changes, while keeping CC74/RPN/reset member isolation. `ordinary_nonzero_channel_keeps_sustain_modulation_volume_and_program` verifies sustain holds a released voice, mod/volume/program settings take effect, and member CC74 does not alter the global filter. |
| F7 MEDIUM Glue drops equal-value boundary anchor | Fixed | Equal-value points at increasing ticks are now retained by `push_note_expression_point`; Glue's merged curve keeps the join anchor. `glue_preserves_equal_value_boundary_anchor` verifies merged `(0,8192),(240,8192),(480,12288)` and identical pre-join rendered samples; existing conflicting and compatible Glue tests still pass. |

**Final verification (`a0416b0`, tree `88ec9644…`):**
- `rusty-cargo +1.97.0` under shared lock with fresh crate invalidation/private XDG+audio env under `xvfb-run -a`, private CLAP fixture SHA-256 `aea279a1…`:
  - workspace: **2,464 passed / 0 failed / 53 ignored across 43 test summaries**; Xvfb errors 0 bytes (`repair-4th-final2-workspace.log`, `repair-4th-final2-xvfb-workspace.log`).
  - strict workspace Clippy `--workspace --all-targets --locked -- -D warnings`: exit 0; release `rt_no_alloc`: **86 passed / 0 failed / 1 ignored**; `build -p daw-plugin-host --locked` exit 0; `fmt --all -- --check` exit 0 (`repair-4th-final2-gates.log`).
  - all ten signed-off F1–F7 regressions and the existing session/boundary/setup/dedup tests pass in the workspace log.
- Real VST3 fixture against fresh debug worker SHA-256 `62ed06f6016a6dc6d4fadf870f81b7fc666bf0d978e9f3f2ce69c720c2107ef8`: pipe and `--shared` both exit 0; DualComponent and SingleComponent effect/instrument 0 late / 0 substituted with member-channel pitch/pressure/CC74 isolation passed; Xvfb error files 0 bytes (`repair-4th-final2-vst3-pipe.log`, `-shared.log`).
- Licence compliance pass, notices empty, 28 script tests pass, `git diff --check` clean; storage 64.28 GB / 70 GB. Queue06-owned files remain identical to `origin/main`; Queue01-owned `studio.rs` edits are disjoint hunks (its lines 995/1022/4042 vs this repair's `compiled_midi_events` lines around 3730–3805). Preserved original expression checkout `a25ab654…` / 54 dirty entries untouched. No merge, install or approval performed; fresh exact-head Astra review, hosted CI, matched install/smoke and physical/owner gates remain.
