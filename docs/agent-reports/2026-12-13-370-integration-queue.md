# Agent 370 · integration queue package

> **Historical intake.** See the [subsequent integration](2026-12-13-370-integration.md) for the current implementation and tests.

> **370 status: DSP complete, Rusty integration pending. Open.** Integration has not started. It waits for the coordinator to confirm that the integration lane is free and to give the base SHA. 370 closes only after independent review and the owner's listening pass are both complete.

## Owner decisions recorded (chat, 13 December 2026, 21:23 Kyiv)

- **Approved:** the saved-settings changes that GATE, TRANSIENT, GLUE, MULTIBAND and DE-ESS need, using Rusty's existing project-format conventions. Conditions: older projects still load, and all five effects keep their settings after save and reopen.
- **Integration start:** only after the coordinator confirms the lane is free and supplies the current base SHA. If the lane is occupied, this package is the queue entry, so nobody duplicates the work.
- **Delivery:** a PR ready for independent review, with UI screenshots, a test project and short listening instructions. The owner coordinates the reviewer and does the listening pass.
- **Still owner-open** (contract section 7, not covered by the approval above): GATE release floor 25 ms; TRANSIENT split interpretation; DE-ESS fixed 4:1 ratio and 0.5/60 ms timing; MULTIBAND page layout. Unless the owner says otherwise, integration builds them as written in the contract.

## What exists now

| Item | Value |
| --- | --- |
| Branch | `contrib/370-dynamics` (contributor sandbox; not pushed, because no GitHub account is linked) |
| Kernel base | `c355e82ce14a8a4e624191b00f0dd89acfac9541` |
| Tested kernel head | `ec5a064374a1b374008068d041c091f1915b6361` (tree `7dc82838119aac44835d4a4b86e559df7b04d4e2`) |
| Delivery | `Rusty-370.patch`, which is `git format-patch c355e82..HEAD`; apply with `git am` |
| Kernel proof | `scripts/dynamics370/run-kernel-checks.sh`: 47 kernel tests, 6 allocation guards, Clippy, fmt, CPU table |

### Drift observed on 13 December, 19:25 UTC

- `main` is now `035191848829c3a88ce406d4a3b6351e1c3cd728` (#165 and #168 merged).
- The branch merges cleanly into it: it only adds files.
- Shared integration files changed since the kernel base: `crates/daw-core/src/migrate.rs` (+26 lines, sampler open warnings) and `crates/daw-engine/tests/rt_no_alloc.rs` (+97 lines, 340 guards). Both must be preserved.
- `EFFECT_PARAM_COUNT` is still 57, `CURRENT_SCHEMA_VERSION` is 18 and `effects/` holds only `spatial.rs`. No ID or kind collision so far.
- This is not the integration base. The coordinator's SHA is.

### Drift observed on 13 December, 23:05 UTC

- `main` is now `e2a319e6f3abe67a5d9a22250f19c9a19d3fc388` (#166, #169, #170 and #171 merged); the branch still merges cleanly.
- Shared integration file changed again: `crates/daw-engine/tests/rt_no_alloc.rs` (+41 lines from #170, 340 review repair). No change to `daw-core` sources, `effects.rs` or the three UI device files.
- Lane status from the owner at 00:59 Kyiv: **not cleared**. 370 stays queued; only the kernel branch is pushed, for visibility.

### Access and ownership recheck, 13 December, 23:20 UTC (01:20 Kyiv)

- GitHub: `Propid332` accepted the collaborator invite with `write` permission; the Claude GitHub App can see and push to `TheGoldiestGoldy/Rusty`.
- `main` is still `e2a319e6f3abe67a5d9a22250f19c9a19d3fc388`.
- Open PRs: #141 (`launch/350-drum-pads`, updated 13 Dec 13:25 UTC), which edits `crates/daw-core/src/model.rs`, `migrate.rs`, `tests/project_fixtures.rs` and `crates/daw-engine/tests/rt_no_alloc.rs`; and #162 (`opencode/420-clock-followup`), which has no 370 overlap.
- No coordinator record clears the lane for 370. Ownership is **uncertain**, so this branch carries no shared-file changes. The `daw-core` part of the integration (five kinds, the `DynamicsParams` payload and parameter slots 57–87) exists only as a local scratch commit, waiting for clearance and reconciliation with #141.

## Integration map (contract section 5, refreshed)

| # | Files (shared, owner-cleared for 370) | Work |
| --- | --- | --- |
| 1 | `crates/daw-core/src/model.rs` | Append `Gate, Transient, Glue, Multiband, DeEss` to `BuiltinEffectKind`; add `dynamics: DynamicsParams` with `#[serde(default, skip_serializing_if = "...::is_default")]`, the way `utility`/`beat` are done. Saving only non-default values keeps older files byte-stable. |
| 2 | `crates/daw-core/src/params.rs` | Append slots from 57 in the contract section 6 order; add `effect_params` and `param_values` entries; bump `EFFECT_PARAM_COUNT`; never renumber. |
| 3 | `crates/daw-core/src/migrate.rs`, `preset.rs`, `tests/project_fixtures.rs` | Follow the current schema-18 rule for additive fields (bump only if the convention requires it); preset names and slots; fixtures for an old file without the kinds and for a new file with all five. |
| 4 | `crates/daw-engine/src/effects.rs` | `mod dynamics370;`; five `EffectUnit` variants holding a kernel plus `AutomatedLinear` controls; `retarget`, `automate`, `clear_automation`, `reset`, `copy_state_from`, `latency` (GATE), `kind`, `kind_tag`, meters. KEY: GATE (and optionally GLUE) gets `KeyPath` in `prepare_shared_with_tempo` like COMP, and `process_tapped` passes `KeyPath::condition`'s level to `Gate::process_keyed`; `key_slots` and `take_key_level` include them. Remove duplicated coefficient and hold constants from `common.rs` by sharing the engine's. |
| 5 | `crates/daw-engine/tests/rt_no_alloc.rs` | One release guard per effect: moving parameters, automation, key, graph playback. Keep the 340 guards. |
| 6 | `crates/daw-ui/src/studio_devices.rs`, `studio_sidechain.rs`, `studio_native_devices.rs`, presets/racks UI | Faces per the design skill (spec card, at most four controls per page, MULTIBAND as low/mid/high/global pages); widen `studio_sidechain.rs:40` (`kind == Compressor`) to keyed kinds; lookahead edits trigger a rebuild; listen/key/band state drawn from real state. |

`graph.rs` and `graph_pdc.rs` should need no change: GATE latency flows through `EffectUnit::latency` like LIMITER. The checklist proves it.

## Remaining checklist (each row needs a test name, a command and an observed value)

### Saved state (owner-approved)

- [ ] Old projects (schema ≤ 18 fixtures and the 350 `legacy-sixteen` file if merged) load unchanged and re-save byte-stable when no 370 effect is added.
- [ ] Each of the five effects with non-default settings, KEY source, bypass and automation keeps every value after save and reopen, checked field by field.
- [ ] A newer-file or unknown-kind file is refused the same way existing kinds are.

### Engine

- [ ] Registration: all five can be inserted, reordered, bypassed and removed in a rack; `kind_tag` values are unique.
- [ ] Automation: every continuous control follows `AutomatedLinear`; stepped controls snap at block edges; lanes are offered only for supported parameters.
- [ ] GATE keyed from another track via the existing COMP key route (HPF, key gain, listen); disconnecting the source falls back to the self key.
- [ ] `dynamics_latency_aligned_on_bypass_and_export`: impulse positions on live and offline render with GATE lookahead 0 and 5 ms, bypass, and mix 0. All are aligned under the existing PDC convention, using real graph and export fixtures.
- [ ] TRANSIENT live/export parity: the same project rendered live and offline matches within the existing parity tolerance.
- [ ] Product `rt_no_alloc` (release) passes with the new guards.
- [ ] Undo/redo of insert, knob, bypass and KEY changes; presets save and recall; rack copy and paste keeps settings.

### Gates

- [ ] Brief guard checks, each with more than 0 tests executed: `effect_parameter_ids_keep_the_existing_stable_mapping`, `legacy_instruments_without_payload_expose_parameters_and_preset_resets`, `eq8_displayed_response_matches_the_real_filter_center_gain`, `senders_with_512_samples_of_latency_arrive_aligned_at_a_return`, `knob_edits_reach_the_shared_store_and_survive_a_save`.
- [ ] Full CI on the exact head (handover section 5 plus the current `ci.yml`, including cargo-deny, PipeWire and plug-in fixtures).
- [ ] Kernel harness rerun on the integrated head.

### Delivery

- [ ] Screenshots of all five faces from the compiled app, plus the design-skill rubric.
- [ ] Test project: a kick track keying GATE on a pad; a drum group with TRANSIENT; GLUE on a bus; MULTIBAND and DE-ESS on a vocal-like or synthetic source. No personal media.
- [ ] Listening instructions (one short paragraph per device), matching the brief's owner checks.
- [ ] Draft PR to `TheGoldiestGoldy/Rusty:main`, marked ready for independent review. **Needs** a GitHub account linked to this session, or a fork or branch the contributor can push to; otherwise the integrated patch goes out the same way as this one.

### Environment readiness (checked 19:25 UTC)

This cloud workspace can install the CI system packages (`apt-get update` succeeded) and fetch the locked crates (`cargo fetch --locked` succeeded). Rust 1.97.0 is installed. The full workspace build has not been attempted yet.
