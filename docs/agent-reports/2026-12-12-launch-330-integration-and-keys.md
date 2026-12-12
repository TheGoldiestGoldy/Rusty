# Launch 330 integration, keyed rack routes and PR readiness

> **Status:** Partial (merge-ready subset). Writer: Claude Sonnet 5.5 successor to `racks330`, 12 December 2026.

## 1. What I implemented

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| Sidechain keys for rack devices | `studio.rs`, `studio_device_racks.rs`, `studio_rack_plugins.rs`, `studio_sidechain.rs` | Predecessor's unstaged WIP, reviewed, formatted and committed. External audio plug-ins and COMPRESSORs inside racks (including nested) receive keys from their source track on the rack's own insert node; reverse cycles are dropped. | IMPLEMENTED, TESTED |
| Integration | merge commit | `origin/main` (a6538dd, #134 warped clips etc.) merged; one conflict in `rt_no_alloc.rs` (two appended tests) kept both. | TESTED |
| Schema | `daw-core/src/migrate.rs` | Branch stays at schema **14** (13 -> 14 adds `Track.racks`). origin/main is 13. Open PR #132 (440 slice 3) also bumps 13 -> 14; whichever merges second must renumber to 15 and add a no-op step. | decision recorded |

## 3. Verification (exact head recorded in the PR)

| Check | Command | Result |
| --- | --- | --- |
| Format | `rusty-cargo +1.97.0 fmt --all -- --check`, plus `rustfmt --edition 2024` on the `include!`d studio files (cargo fmt does not see them) | passed |
| Clippy | `clippy --workspace --all-targets --locked -- -D warnings` | passed |
| Tests | `xvfb-run -a RUST_MIN_STACK=16777216 test --workspace --locked --no-fail-fast` | 1400 passed, 0 failed, 41 ignored |
| Stack overflow | without `RUST_MIN_STACK`, daw-ui aborts with a stack overflow in the debug build (known, on main; CI passes) | noted |
| Release allocation | `test -p daw-engine --release --test rt_no_alloc` | 65 passed, 1 ignored |
| New regression | `rack_plugin_studio_tests::nested_external_key_is_sample_aligned_and_reverse_cycle_is_dropped` (real CLAP fixture) | passed |
| `git diff --check` | | clean |

Not done: listening, physical controllers, desktop pointer walkthrough, installation, independent review.

## 5. What remains
- Native instrument parameter mapping menus in the Channel (assignment of native instrument knobs to macros).
- Keyed routes for external instruments are intentionally unsupported (effects only).
- Schema renumber coordination with #132; owner checks (macro knobs, MIDI Learn, instrument racks by ear, external devices in racks).
- Independent exact-head review, CI, merge, install.

## 6. Git
Branch `codex/330-racks-macros`. Nothing merged or installed.

## Follow-up: rack compatibility (branch `codex/330-rack-compat-followups`)
- Dropped `deny_unknown_fields` on `DeviceRack`, `RackChain`, `RackMacro`, `MacroMapping`, `MacroTarget`; a schema N+1 file with unknown rack fields now opens read-only (test).
- Undo labels: grouping reads "Group devices", an inserted audio rack or preset "Insert rack", a new instrument rack "Add instrument rack". An instrument-rack preset recall is indistinguishable from creating one in project state, so both read "Add instrument rack".
- Damaged racks: decision is to keep refusing the whole project, with a plain message and the file untouched. Dropping a rack would silently destroy macros/branches on the next save, and the compiler assumes validated racks. Not changed to partial load.
- rustfmt churn in `studio_sidechain.rs` / `studio_plugins_menu.rs` was not reverted: it is mixed into functional edits, and those `include!`d files are not covered by `cargo fmt`, so leaving them formatted is safer.
- Schema unchanged (14). Native instrument knob mapping menus remain open (second PR).
