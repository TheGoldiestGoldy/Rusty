# Launch 07A · Preserve tempo and meter on save

4 December 2026, Lisbon. Codex. The save repair is verified and the broader 07A feature remains partial.

## Implementation and current state

The project model now retains the optional `tempo_map.ramp_starts` and `meter_changes` fields written by brief 11 schema 4 builds. Older files without them keep their defaults. Meter changes follow the same signature validation and bar ordering as brief 11. Both project serialization and the snapshot path used by Save and Autosave preserve the fields through the existing v4-to-v5 migration. The v5 fixture and key inventory now exercise both fields alongside the automation lanes.

The repair is persistence-only. Tempo ramp playback, meter-aware Arrangement behavior and tempo automation are separate brief 11 work.

## Verification

The new regression failed before the repair because the serialized ramp array was missing. After the repair it verified the fields on disk and reopened the same project through direct serialization, pretty snapshot save and compact snapshot save. A second probe linked the preserved brief 11 core build, generated a v4 project with a ramp at tick 0 and a 7/8 change at bar index 4, then migrated, snapshot-saved and reopened it using the updated 07A core. Both fields survived with identical values.

| Check on Rust 1.97.0 | Result |
| --- | --- |
| `cargo +1.97.0 test --locked -p daw-core --test project_fixtures` before updating the branch with main | 9 passed, 1 ignored |
| `cargo +1.97.0 test --workspace --locked` on the updated 07A branch | 770 passed, 0 failed, 19 ignored |
| `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 41 passed |
| `cargo +1.97.0 fmt --all -- --check`, `git diff --check origin/main...HEAD`, and third-party notice check | Passed |

The preceding recorded full 07A implementation checkpoint passed 713 with 16 ignored. The new totals include changes from updated upstream main. Local evidence is in `target/07a-save-workspace.log`, `target/07a-save-clippy.log`, `target/07a-save-release-rt.log` and `target/07a-save-cross-branch.log`. Desktop and listening acceptance remain open.

## Git and handoff

The fix commit is `1e02749177b8e6738fe690c47cfab390b6dcd215` on `launch/07a-param-contract`, starting from `ef8d227e25cae25f1699b4a975d8dcd3da7e7a03`. The workspace and realtime tests cover `a3b961c7a0f5cc99c36b6aea47e759daa79c67d7`, which incorporates upstream main `7aa8161b729b3f57003e20672637f71e6789f04c`. Both sides of the changelog and core module conflicts were retained. This report is the only file added after that source revision.

Brief 11 remains at `dd8e6b122e0107e39bcdfda4c6659bf942976358`. Its handoff and the coordinator inbox record the agreed file shape for later integration. Independent review, explicit owner approval for the schema merge and the rest of brief 07 remain open. The coordinator stays paused.
