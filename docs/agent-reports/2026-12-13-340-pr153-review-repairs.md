# Launch 340 follow-up · the three merged sampler review findings

**13 December 2026, 13:53 WET.** Writer: OpenCode. Worktree
`/home/johnny/Projects/Rustie-wt/340-sampler-zones`, branch
`launch/340-sampler-zones`.

PR #153 was merged by the owner at `acf40f9` while this repair pass was
running, so the fixes are in the documented bounded follow-up PR #165 rather
than in #153. Code head before the report commit:
`f459c0af97184d712780e47a66cbc49296ab3261`.

## What changed

### 1. Stop/Seek restarts sampler round robin and RNG

`Graph::reset` (production Stop, Seek and arrangement seek) called only
`all_notes_off`, leaving the SAMPLER/MULTISAMPLER `seq` counters and seeded RNG
across the stop, so the next play was not the same performance.

- `Instrument::reset_performance` (default no-op), `Source::reset_performance`,
  and `Graph::reset` now restarts the sequencer state after stopping voices.
- A full `Instrument::reset` was deliberately not used: `rustysynth`'s
  `Synthesizer::reset` returns channels to program 0, which would lose a
  SoundFont preset on Stop.
- SAMPLER and MULTISAMPLER override the hook; their full `reset` delegates the
  same two fields.

Test: `stop_and_seek_restart_the_sampler_round_robin` (graph module) drives the
production reset with a real two-zone sampler and also proves that the same
graph without the reset moves to zone 2. Mutation-checked by commenting out the
`reset_performance` call: the test fails, then it was restored.

### 2. Persisted zones and slices are validated on load and save

`SamplerZone::validate`/`SamplerState::validate` existed but nothing called
them.

- `Project::validate_samplers` / `validate_track_samplers` check the track
  instrument and native devices inside racks.
- Called by all three `load_project_bytes` paths, `project_to_json`, and the
  background snapshot `to_json`. Load refuses the file unchanged with the
  track name and exact range; save refuses the same state.
- Engine boundary: `SamplerZoneSet::new` drops reversed bounds, regions outside
  `0..1`, and round-robin position zero.
- No schema change, no new dependency, no new saved field. Old projects have
  no zone fields.

Tests: `invalid_persisted_sampler_zones_are_refused_on_save_and_load` (valid
round trip; reversed range refused on save naming `Keys`; the same damage
injected into saved JSON refused at load) and
`invalid_persisted_sampler_slices_are_refused_on_save`.

### 3. Round robin never steps into a hole

`group_len` was the maximum position, so `{1,3}` still visited 2, and a
position whose zone covered only another key/velocity range was chosen for a
hit it could not answer; both were silent. Random mode hit the same holes.

- For each group, the position set is built from the zones that match the
  note and velocity, and the cycle/random index selects inside that sorted set.
- Fixed-size bitmask work only; no allocation.

Tests: `sparse_round_robin_positions_never_play_a_silent_hit`,
`round_robin_positions_follow_the_key_range_of_each_layer`,
`seeded_random_round_robin_skips_positions_outside_the_hit`,
`zone_set_drops_ranges_that_can_never_match`. Mutation-checked both ways:
removing the per-hit filter fails the range and random tests; indexing
`1..=count` fails the sparse test.

## Verification (exact tree `f459c0a`, shared `rusty-cargo`, Rust 1.97.0)

- `fmt --all -- --check`: clean
- `clippy --workspace --all-targets --locked -- -D warnings`: clean
- `test --workspace --locked` (Xvfb, `RUST_MIN_STACK=16777216`): 1578 passed,
  0 failed, 45 ignored
- release `rt_no_alloc`: 73 passed, 1 ignored
- scripts tests: 25 passed
- licence compliance, third-party notices `--check`, `git diff --check`: clean
- storage 39.35 GB / 60 GB after the runs; no cleanup needed or performed

The earlier full `-p daw-engine` suite also passed (424 passed, 4 ignored) and
the daw-ui sampler tests (6 passed).

## Limitations

- Slices 1-5 only. Slice 6 (warp inside the SAMPLER) remains blocked on the
  architecture decision in the brief and is neither implemented nor claimed.
- Owner physical checks 1-2 and 250's listening acceptance remain pending.
- No speaker listening or hardware measurement in this pass.
- PR #165 is not merged; it needs a fresh independent exact-head review and
  green CI.

## Git

Branch `launch/340-sampler-zones`, pushed without force. Commits: `407d32f`
(validation), `4d0ae89` (Stop/Seek), `9f7c2b0` (round robin), `7d9f992` and
`f459c0a` (current `origin/main` merges). No canonical-checkout changes.

## Review round 2 (same day, after the first independent review)

The first independent review on `f459c0a` (Codex and Gitar) accepted the
round-robin fix and raised two defects in the other repairs. Both were
reproduced and fixed on head `75101ca21df3ea49a5c244b219dd6e22c6bdecfc` (code tree `66fe2f6`).

### A. The Stop/Seek hook never reached the production wrapper

`AutomatedInstrument` (`crates/daw-engine/src/instruments.rs`) is the wrapper
the production graph installs around every native device, and `Trimmed`
(`crates/daw-engine/src/native/mod.rs`) wraps the mda ports. Both forwarded
`reset` and `all_notes_off` but not the new `reset_performance`, so the trait
no-op ran and Stop/Seek still left the SAMPLER's `seq` and seeded RNG
untouched in the app. Both wrappers now forward it. The graph regression test
now builds its node with `AutomatedInstrument::wrap` and a real SAMPLER spec
(uid 42) instead of a bare instrument. Mutation-checked: removing either the
`Graph::reset` call or the wrapper forwarder makes the test fail.

### B. Refusing the whole file regressed "keep projects loadable"

The first repair pass refused any project containing an invalid saved zone or
slice, which an older or externally edited file could not recover from in the
app. Loading now repairs instead:

- `Project::repair_samplers` drops the invalid zones/slices from the track
  instrument and from native devices inside racks.
- `load_project_bytes` (all three paths) returns the dropped reasons in the
  new `LoadedProject.warnings`; the file on disk is untouched and the UI shows
  the warning banner.
- `project_to_json` and the snapshot `to_json` still validate, so a dead
  mapping is never written, and the repaired project saves again.

Test `invalid_persisted_sampler_zones_are_dropped_on_load_and_refused_on_save`
covers the openable damaged file, the warning text naming the track and range,
the guaranteed save of the repaired project, and the refused save of the
damaged state.

### Gates on `66fe2f6`

fmt clean; workspace clippy `-D warnings` clean; workspace tests under Xvfb
1578 passed / 0 failed / 45 ignored; release `rt_no_alloc` 73 passed / 1
ignored; scripts tests 25; licence compliance, notices `--check`, `git diff
--check` clean; storage 39.35 GB / 60 GB.

### Final head

`75101ca21df3ea49a5c244b219dd6e22c6bdecfc` adds one UI-only commit so a
newer-schema file that also needed a sampler repair shows both messages
instead of hiding the warning. The full local gates were rerun on this tree:
fmt and workspace clippy clean, workspace tests 1578 passed / 0 failed / 45
ignored, release `rt_no_alloc` 73 passed / 1 ignored.
