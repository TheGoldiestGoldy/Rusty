# Queue 59 · Bind existing services

**Status** Local software candidate, 27 December 2026. Sonnet wrote the initial change. The coordinator repaired the tests and documentation after Opus preflight. Private review and hosted checks are separate.

## 1. What changed

Manual and guided mastering share the existing recipe planner and apply operation. The scan key records the target, optional frame range, content fingerprint and sample rate. A pending edit is observed before scanning or comparing a result. A take blocks application before history changes. A different rate or a changed preview invalidates the plan.

The registry describes 20 intended destinations and access modes. All 20 tools remain incomplete and hidden. The change adds no renderer, audio callback, visible tool, project field or dependency.

## 2. Observable evidence

On the repaired source tree `fe343f1184a448b83089ef927b51b7b911600a9f`, 53 automated checks passed. The drop test exercises a full eight-device master, a master one slot short of the recipe, a confirmed insertion with exactly enough space, and two independent undo steps. The saved-project comparison checks decoded float samples in a fresh Studio. No screenshots or physical listening evidence are claimed.

## 3. Verification

| Check | Result before private review |
|---|---|
| `python3 scripts/test-local.py -p daw-core -p daw-ui -- mix_mf01_` plus nine upstream workflow filters | 53 passed together. The focused set contains 19 core and 25 UI checks. |
| Temporary refusal regressions, restored before testing | Marking a refusal dirty failed the drop and both assisted take tests. Omitting the capacity error failed the drop test. |
| `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed after renaming the nested test module. |
| Source layout, license compliance and script tests | Passed. 92 script tests ran. |
| Full workspace, release callback gate and hosted CI | Tracked separately against the committed head. |
| Installed application, audio hardware and listening | Not tested. |

## 4. Limits

The scan fingerprint relies on observed project history. The caller must supply current values. Coarse registry destinations do not replace tool-specific checks for the selected device, key, reference or range. The legacy fixture combines a disabled CLAP insert and built-in effects. It does not start an external plug-in.

## 5. Remaining verification

Verify the committed head against current main, run the full suite and obtain independent approval. Keep installation, listening and owner acceptance separate. Check the original and guided workflows side by side during installed qualification.

## 6. Git state and deliverables

The local branch is `advanced/q59-current-main` in `q59-current-main`, based on `8b653f53036a72bc332fb828e3ce1bac4331f603`. The source tree above precedes this report. The commit containing this report identifies the candidate. At report preparation no PR had been opened.

- Core files under `crates/daw-core/src/` are `lib.rs`, `mix_plan.rs` and `mix_plan_tests.rs`.
- UI files under `crates/daw-ui/src/` are `studio.rs`, `studio_mastering.rs`, `studio_mastering_assist.rs`, `studio_mastering_assist_tests.rs`, `studio_mastering_assist_mix_tests.rs`, `studio_mastering_ui_tests.rs`, `studio_mix_bindings.rs` and `studio_mix_bindings_tests.rs`.
- Also included are `CHANGELOG.md` and this report. The staged additions were checked for credentials, personal paths and unrelated files. Local diagnostics and audio fixtures are excluded.

## 7. Next-agent handoff

Read `studio_mix_bindings.rs` and the launch plan's `evidence/MF01/bindings.md`. The local test log is `engineering/diagnostics/59-current-extended-fe343f1184a448b83089ef927b51b7b911600a9f.log`. Use the existing offline renderer and the guarded insert routes. Keep the parked writer checkout intact. Inspect the exact committed diff and test evidence before publication.
