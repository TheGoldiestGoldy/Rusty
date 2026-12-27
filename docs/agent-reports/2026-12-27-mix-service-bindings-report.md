# Queue 59 · Bind existing services

**Status** Local software verification, 27 December 2026. Independent review, hosted checks and installed qualification are recorded separately.

## 1. What changed

Manual and guided mastering share the existing recipe planner and apply operation. The scan key records the target, optional frame range, content fingerprint and sample rate. The constructor rejects zero Hz and stores the rate in a private nonzero field. A pending edit is observed before scanning or comparing a result. A take blocks application before history changes. A different rate or a changed preview invalidates the plan.

The registry describes 20 intended destinations and access modes. All 20 tools remain incomplete and hidden. The change adds no renderer, audio callback, visible tool, project field or dependency.

## 2. Observable evidence

On source tree `4082dff3e8d5d46c2c1e801fc292c1e91cf2e202`, 54 automated checks passed. The drop test covers a full eight-device master, one slot too few, a confirmed insertion with exactly enough space, and two independent undo steps. The variation test compares every effect in order, disregarding only regenerated IDs. The saved-project comparison checks decoded float samples in a fresh Studio.

## 3. Verification

The following command runs 19 core and 26 UI tests prefixed with `mix_mf01_` plus nine existing workflow tests.

```bash
python3 scripts/test-local.py -p daw-core -p daw-ui -- mix_mf01_ \
    mixing_and_mastering_browser_is_searchable_and_keyboard_can_insert \
    hidden_recipe_and_effect_rows_cannot_be_inserted_by_keyboard \
    drop_apply_routes_bus_recipes_to_track_and_master_recipes_to_master_only \
    library_drop_acceptance_matches_recipe_destinations \
    full_frame_recipe_insertion_and_os_drop_remain_independent \
    adv_q39_studio_cancel_real_scan_refuses_late_result \
    adv_q39_matched_audition_uses_verified_passage_and_stops_when_stale \
    adv_q39_ui_gain_shifted_reference_is_matched_by_attenuation_only \
    mastered_export_matches_playback_and_the_final_file_is_measured_after_resampling_dither
```

| Check | Result |
|---|---|
| Focused command above | 54 passed, 0 failed. |
| Refusal and variation regressions | A zero-rate key passed validation before the fix. Deliberately changing the enabled state of one effect failed the new comparison even with the same chain length. The mutation was removed. |
| Earlier refusal mutations, restored before testing | Marking a refusal dirty failed the drop and both assisted take tests. Omitting the capacity error failed the drop test. |
| Formatting, strict Clippy, workspace tests, release callback checks, script tests, layout and license compliance | See the verification record for the exact commit in [PR #412](https://github.com/TheGoldiestGoldy/Rusty/pull/412). |
| Installed application, audio hardware and listening | Not tested. |

## 4. Limits

The scan fingerprint relies on observed project history. The caller must supply current values. Coarse registry destinations do not replace tool-specific checks for the selected device, key, reference or range. The legacy fixture combines a disabled CLAP insert and built-in effects. It does not start an external plug-in.

## 5. Remaining verification

Verify the committed head against current main, run the full suite and obtain independent approval. Keep installation, listening and owner acceptance separate. Check the original and guided workflows side by side during installed qualification.

## 6. Git state and deliverables

[PR #412](https://github.com/TheGoldiestGoldy/Rusty/pull/412) targets main. The focused run used the source tree before updating this report.

- Core files under `crates/daw-core/src/` are `lib.rs`, `mix_plan.rs` and `mix_plan_tests.rs`.
- UI files under `crates/daw-ui/src/` are `studio.rs`, `studio_mastering.rs`, `studio_mastering_assist.rs`, `studio_mastering_assist_tests.rs`, `studio_mastering_assist_mix_tests.rs`, `studio_mastering_ui_tests.rs`, `studio_mix_bindings.rs` and `studio_mix_bindings_tests.rs`.
- Also included are `CHANGELOG.md` and this report. The staged additions were checked for credentials, personal paths and unrelated files. Local diagnostics and audio fixtures are excluded.

## 7. Next-agent handoff

Read `studio_mix_bindings.rs` for the shared service map. Construct keys with `ScanKey::new` and handle `Refusal::InvalidSampleRate`. Use the existing offline renderer and guarded insert routes. Repeat the focused command and verify the installed manual and guided workflows separately.
