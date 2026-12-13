# Brief 330 rack persistence checkpoint

## Implemented

Track device order now references audio and instrument racks by UID. A rack owns ordered branches, their existing instrument and insert payloads, and eight macros. Validation checks depth, size, ownership, placements, zones and normalized mappings. Mixed effect grouping and transparent ungrouping preserve signal order, device UIDs, plug-in state, sidechains, automation targets and child A/B state. Rack presets preserve opaque plug-in state and remap internal IDs on insertion. Portable presets omit project-local sidechain sources.

This is the core checkpoint. Graph compilation, audible branch mixing, live automation, instrument grouping, device controls and the application’s undo integration still need implementation.

## Verification

- Base `39616e9229e2d64d88c02d42b4c911a17ca1c1e1`. All work was in the assigned `codex/330-racks-macros` worktree.
- `rusty-cargo +1.97.0 test --locked -p daw-core --lib device_rack::` passed five tests.
- `rusty-cargo +1.97.0 test --locked -p daw-core --test project_fixtures -- --include-ignored --test-threads=1` passed 21 tests, including the fixture generator.
- Pinned rustfmt check passed for the changed core model, preset, migration, snapshot and fixture files. `git diff --check` passed.
- Project schema 12 is provisional against the schema 11 base. Allocate the next schema number after integration and retain the other branch's fixtures if another migration lands first. The historical project fixtures are preserved.
- Storage gate passed at 34.98 GB of 60 GB after the fixture suite. Builds used the locked shared target. No cleanup was performed.

## Resume

Integrate the version boundary against the selected main, then add graph lowering through the existing compensation path. Preserve the existing serial graph and worker state for unchanged transparent groups. Add real-time automation, preset UI and normal command integration before review, merge or install. Tests for phase alignment, instrument splits, normal UI, live/export parity and release callback allocation remain open.
