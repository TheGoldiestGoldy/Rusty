# Brief 360 · Tempo/meter-synced modulation core and reserved hook request

**20 December 2026 · OpenCode Go DeepSeek V4.1 Flash Max · subscription only.**
Branch `launch/360-tempo-meter-sync`, based on main `eddcb11b81a10fb8faa1d24fe48c216ee61f56c8`; code commit `827e22f4d412a12f5eb57dc2eba791ff6cd1e818` (tree `ff81408e2c4622a6ec00148f7e7d8e82b87dc088`) merged with current main in `67d3dd4134ff92cc11fbbf0197f1b687bddebb8e` (tree `b754ed23c6be9ee35557378a5ecb6c200602cf14`); draft PR [#228](https://github.com/TheGoldiestGoldy/Rusty/pull/228). No self-review, merge, install, chart publication, owner contact or physical listening is claimed.

## 1. What I implemented

- **Timeline-aware modulation core (`crates/daw-engine/src/beat_effects.rs`, `crates/daw-engine/src/effects.rs`):**
  - Added public `RackTimeline`, prepared off the audio thread from the project `TempoMap`, initial `TimeSignature`, and `meter_changes` using `TempoTimeline` and `MeterTimeline`.
  - Synced LFO phase now follows the project's musical timeline for every `LfoSync` setting: note divisions use tempo-integrated ticks and `Bar`/`Bars2`/`Bars4` use meter-aware bar position. Lookups are allocation-free.
  - `EffectRack::set_modulation_timeline(Arc<RackTimeline>)` stores an optional immutable timeline and passes it per frame to Chorus, Flanger, Phaser, Auto Pan and the Filter LFO. With no timeline attached, the previous opening-`RackTempo` behavior is preserved exactly.
  - Existing unit `process` methods remain available in test builds; production effect dispatch uses the timeline-aware path. No dependency, schema or project-format changes.
- **Failing-first and active regressions (`crates/daw-engine/tests/modulation_renders.rs`, `crates/daw-engine/src/beat_effects.rs`):**
  - Preserved regression `timeline_synced_auto_pan_follows_tempo_steps_ramps_and_meter_changes` reproduced on current base: tempo step frame 25000, ramp frame 73000 and meter change frame 145000 all produced RMS 0.0000 where audible square-wave tremolo was expected (`360-transfer-20261220-0006/evidence/194-red-tempo-meter-sync-main.log`).
  - The active regression now attaches a `RackTimeline` through the new API and passes at all three scenarios (`195-green-timeline-core.log` / `214-final-modulation-renders-merged.log`: 3 passed, 2 ignored).
  - Added `rack_timeline_tests`: table-driven checks across every synced `LfoSync` division for tempo step, tempo ramp and 4/4→3/4 meter change maps, plus fallback-to-opening-tempo coverage (`198` / `215`: 2 passed).
  - Added ignored reserved-hook regression `graph_builder_project_timeline_reaches_synced_effect_racks`; it intentionally fails on current head with the original tempo-step assertion (`196-red-graph-hook-missing.log`, `216-hook-red-merged.log`) until the shared hook below is coordinated.
- **Reserved shared-path hook request (not applied):**
  - A clean-applying patch is preserved at `360-transfer-20261220-0006/evidence/200-360-tempo-graph-hook.patch` (`git apply --check` clean against this head).
  - Required change is limited to supervisor-reserved `crates/daw-engine/src/graph.rs`: store an optional `Arc<RackTimeline>` on `GraphBuilder`; build it in `project_timeline` (and `plugin_transport`) from the maps already passed there; in `build`, call `node.effects.set_modulation_timeline(Arc::clone(timeline))` for all nodes. `Studio::compiled_export_routing` already calls `GraphBuilder::project_timeline` with the project tempo map, signature and meter changes for both playback and offline/export paths, so no `studio.rs` edit is needed once this hook is transferred.

## 2. Current state / screenshots

This is an audio-engine timing change with no user-visible layout change, so no new screenshots were captured. Exact merged-head private release binary `Rusty v0.1.0-dev (67d3dd4134ff)` passed `--check-project` on the existing synthetic project (`221`–`223`). The production graph cannot yet exercise the new timeline until the reserved `graph.rs` hook is applied; no end-to-end Studio/export repair is claimed.

## 3. Verification

All logs are in launch-plan packet `360-transfer-20261220-0006/evidence/`.

- Pickup verified `PR #222` merged as `3a18702`; current task branch started clean from main `6bb1eba` and was reconciled with live main `eddcb11` by normal merge (chart/docs-only delta) before final checks.
- Exact Rust source is identical between code commit `827e22f` and merged head `67d3dd4` (`212-final-rust-tree-equivalence.log`: `git diff --quiet 827e22f..HEAD -- crates Cargo.toml Cargo.lock` exit 0).
- Exact Rust source full gates: workspace `202-final-workspace.log` **2,289 passed, 0 failed, 65 ignored across 42 result summaries** under private XDG/null audio/Xvfb and `RUST_MIN_STACK=16777216`; strict workspace all-targets Clippy `203` **pass**; format `201`/`213` **pass**; release `rt_no_alloc` `204` **84 passed, 0 failed, 1 ignored**; scripts `205`/`217` **25 passed**; license `206`/`218` **pass**; notices `207`/`219` **empty pass**; `git diff --check` `208`/`220` **pass**.
- Focused: `daw-engine --lib` `199` **553 passed / 10 ignored**; active timeline render test `214` **3 passed / 2 ignored**; timeline unit tests `215` **2 passed**. Reserved-hook regression `216` fails as expected.
- Release binary final stamp `221` **pass**; private version `222` **`Rusty v0.1.0-dev (67d3dd4134ff)`**; `--check-project` `223` **pass**.
- Storage at final guard: **61.60 GB / 70 GB**; shared build lock/wrapper, 2 GB preflight and cleanup protections retained; no manual deletion or cleaner bypass.

## 4. Known issues and honest limitations

- **End-to-end integration is BLOCKED on reserved `crates/daw-engine/src/graph.rs`:** the production graph does not attach `RackTimeline` yet, so live Studio playback and export still use the opening `RackTempo` until supervisor coordinates ownership and applies the hook patch. `graph.rs` was not edited.
- **Existing `DelaySync` delay-time scheduling** remains opening-`RackTempo` based; this slice covers the preserved synced-modulation regression and LFOs in Chorus, Flanger, Phaser, Auto Pan and Filter. Delay time-following can be evaluated separately if required.
- **96 kHz parallel-route compensation dropout** remains assigned to supervisor 05 and was not touched.
- Independent review, merge, matched installation, physical listening and owner acceptance remain open; prior design observations remain unchanged.

## 5. What remains and recommended next priorities

1. Supervisor: coordinate ownership/transfer for the single `graph.rs` hook in `200-360-tempo-graph-hook.patch` (or approve equivalent) and apply it on a serialized branch; unignore/run `graph_builder_project_timeline_reaches_synced_effect_racks`, then verify Studio live and offline/export graph behavior across tempo step, ramp and meter change.
2. Fresh independent read-only review of the core commit and hook once integrated; then hosted CI and integration/installation gates as separately authorized.
3. Keep the separate 05/209 parallel-route dropout lane independent; no graph/engine edits were made by 360.

## 6. Git and files

- Branch `launch/360-tempo-meter-sync`, remote branch pushed normally; draft PR [#228](https://github.com/TheGoldiestGoldy/Rusty/pull/228); base main `eddcb11`.
- Code commit `827e22f4d412a12f5eb57dc2eba791ff6cd1e818` (tree `ff81408e2c4622a6ec00148f7e7d8e82b87dc088`), merged main `67d3dd4134ff92cc11fbbf0197f1b687bddebb8e` (tree `b754ed23c6be9ee35557378a5ecb6c200602cf14`), followed by this report-only commit.
- Changed product/test files: `crates/daw-engine/src/beat_effects.rs`, `crates/daw-engine/src/effects.rs`, `crates/daw-engine/tests/modulation_renders.rs`; plus this report. The merge also brought in the main chart/docs files from `eddcb11`.
- Three original untracked 2026-12-13 checkpoint reports remain untracked and byte-identical.
- No merge, installation, self-review, chart publication, owner message or reserved-path edit was performed.

## 7. Instructions for the next agent

Read `360-transfer-20261220-0006/tempo-meter-graph-hook-request.md` and `200-360-tempo-graph-hook.patch`. Verify branch/remote/head and untracked report preservation. Do not edit reserved `graph.rs/engine.rs/rt_no_alloc.rs/studio_mastering.rs/studio_browser.rs` or 420/460 active paths without supervisor handoff. Once graph ownership is available, apply the hook, remove the `#[ignore]` on the hook regression, rerun its failing-first expectation (should now pass), then run focused render/unit tests and full gates on the combined candidate; keep the 96 kHz dropout separate.

## Follow-up · GraphBuilder hook applied and Studio live/export verified (20 December 2026)

The coordinator, as sole 05 graph owner, documented a narrow transfer of only the `GraphBuilder` modulation-timeline field/initialization, `project_timeline`/`plugin_transport` setup, and `build` attachment in `crates/daw-engine/src/graph.rs`; all `DelayLine`, routing, builder history reservation and other graph/engine regions remained 05-owned and untouched, and no 05 checkout was edited.

- Applied `360-transfer-20261220-0006/evidence/200-360-tempo-graph-hook.patch` to `crates/daw-engine/src/graph.rs` in this branch.
- Removed the `#[ignore]` from `graph_builder_project_timeline_reaches_synced_effect_racks`; it now passes (`226-green-graph-timeline-hook.log`: 1 passed / 0 failed), and `modulation_renders` passes 4 / 2 ignored (`227-green-modulation-renders-hooked.log`).
- Added `studio_live_and_export_follow_tempo_steps_ramps_and_meter_changes` in `crates/daw-ui/src/studio_beat_fx.rs`: a real Studio MIDI sine track with Auto Pan Tremolo/Square/Depth 1 is rendered through `compiled_graph_with_live(false)` **and** through `compiled_plugin_export_graph()` + `render_offline` for tempo step, tempo ramp and 4/4→3/4 meter change; it checks audible/muted phase windows and asserts live playback and offline export PCM are identical (`229-green-studio-live-export-timeline.log`: 1 passed / 0 failed).
- Final tested source commit `ac5ca780969ebfb86c4d63c919b27f552860b49c` (tree `f428c60566cae32b62e0db4f40ac5beb5922ba3a`). Exact-head gates: format `230-final-fmt.log` pass; workspace `231-final-workspace.log` **2,291 passed / 0 failed / 64 ignored across 42 summaries**; strict all-targets Clippy `232-final-clippy.log` pass; release `rt_no_alloc` `233-final-rt-release.log` **84 passed / 0 failed / 1 ignored**; scripts `234` 25 passed; license `235` pass; notices `236` empty pass; `git diff --check` `237` pass; release `daw-ui` build `238` pass with private binary `239` **`Rusty v0.1.0-dev (ac5ca780969e)`** and `--check-project` `240` pass.
- Remaining limitations: existing `DelaySync` echo-time scheduling still follows the opening `RackTempo`; the 96 kHz parallel-route compensation dropout stays assigned to supervisor 05; fresh independent review, hosted CI, merge, installation and physical listening remain supervisor/owner gates. No self-review, merge, install or chart publication occurred.

## Repair follow-up · Sol review findings on head `4e580e3` (20 December 2026)

Fresh independent Sol review of draft PR #228 head `4e580e3db8273c3364172790d1aa666bcbddd96d` found one P1 phase bug and one P2 live-update gap. This follow-up repairs P1 in 360-owned files and prepares the exact P2 hook for supervisor transfer without editing reserved clock-adoption or graph/engine regions.

### P1 · bar-synced phase repaired

- **Root cause:** `RackTimeline::lfo_phase` treated the second tuple field from `MeterTimeline::bar_at_tick` as an offset inside the bar, but `crates/daw-core/src/meter.rs` returns the absolute bar-start tick there. Fixed 4/4 Bar phase was therefore frozen at zero and `Bars2`/`Bars4` were wrong.
- **Fix (`crates/daw-engine/src/beat_effects.rs`):** phase now uses the actual bar start: `bar + (tick - bar_start) / bar_ticks(meter)`, divided by 1/2/4 for `Bar`/`Bars2`/`Bars4`. Exact integer-tick boundaries are recognized via `TempoTimeline::frame_at_tick(rounded) == position`; non-boundary fractional ticks keep their fractional offset and use the truncated tick for meter lookup.
- **Failing-first evidence:** `evidence/244-red-bar-phase-unit.log` (new independent unit test failed: frame 24000 expected `.25`, got `0`; existing mirrored oracle also failed), `evidence/245-red-bar-tremolo-audio.log` (real square tremolo frame 72000 expected muted, got RMS `0.1124`), and `evidence/246-red-studio-meter-oracle.log` (Studio mirrored oracle failed).
- **Independent coverage:** `rack_timeline_bar_divisions_use_actual_bar_start_and_boundaries` checks all three bar divisions at 48 kHz/120 BPM for fixed 4/4 and 4/4→3/4: frames `24000/72000/114000/150000` yield Bar phase `.25/.75/.25/.75`; `Bars2`/`Bars4` yield `.125/.375/.625/.875` and `.0625/.1875/.3125/.4375`; also covers frame 0, exact boundary frames `96000/168000`, fractional frame `95999` (`3839.96/3840`) and fixed-4/4 boundaries. `bar_synced_square_tremolo_uses_real_bar_start_and_boundaries` asserts audible windows at frames 24000/114000 and muted windows at 72000/150000 in a real Auto Pan square-tremolo render. The Studio live/export oracle and `modulation_renders` oracle now use the true bar start with boundary handling.
- **Green evidence:** `evidence/247-green-bar-phase-unit.log` (3 passed), `evidence/248-green-modulation-renders-bar.log` (5 passed / 1 ignored), `evidence/249-green-studio-meter-oracle.log` (1 passed).

### P2 · live meter-change update reproduced and prepared for transfer

- **Reproduction:** added ignored regression `studio_live_meter_change_updates_modulation_timeline` in `crates/daw-ui/src/studio_beat_fx.rs`. With live opening 4/4→3/4 scheduled before sample 36000, frame 42000 expects 3/4 phase `.583` (muted); stale 4/4 phase `.438` is audible. Red evidence `evidence/250-red-live-meter-update.log`: RMS `0.0349` where muted `< 0.01` is expected.
- **Owned mechanism (`crates/daw-engine/src/effects.rs`):** added `EffectRack::replace_modulation_timeline(Arc<RackTimeline>) -> Option<Arc<RackTimeline>>`, returning the previous timeline so the caller can retire it off the render thread.
- **No-allocation and ramp cost coverage:** new `crates/daw-engine/tests/modulation_timeline_rt.rs` attaches a timeline, replaces it live at frame 36000 under `assert_no_alloc` (returning the old Arc for control-thread retirement), verifies frame 42000 is muted, and processes a tempo ramp under `assert_no_alloc`. It also times five timeline-synced effects (including Bar sync) over a tempo ramp: median `2862.6 ns/frame` at 48 kHz (`13.74%` of a 128-frame deadline). Evidence: `evidence/253-green-timeline-rt-bar-ramp-cost.log` (2 passed / 0 failed).
- **Precise hook requested (not applied):** clean-applying patch `evidence/252-live-modulation-timeline-hook.patch` (`git apply --check` clean, `evidence/254-hook-patch-check.log`, SHA-256 `d2fdecb27c8686a81d2c045bcd47f8d14c0d4cc068ec3f5788c6a9e47132cf55`) changes only reserved `crates/daw-engine/src/session/clock_update.rs` and `apply_session_scene_clock` in reserved `crates/daw-engine/src/graph.rs`: build the incoming `Arc<RackTimeline>` on the control thread in `SessionSceneClockUpdate::new`, carry `old_modulation_timelines` in the existing boxed update, replace each node's rack timeline in `apply_session_scene_clock`, and let the existing `retired_scene_clocks` ring return old Arcs to the controller thread. No `engine.rs`, `rt_no_alloc.rs`, or 420/460 edit is needed. Full request: `360-transfer-20261220-0006/live-modulation-timeline-hook-request.md`.
- **Blocker:** the hook was not applied because `session/clock_update.rs` and `apply_session_scene_clock` are reserved 05/supervisor clock-adoption regions and only the prior narrow `GraphBuilder` transfer was granted. After supervisor transfer, remove `#[ignore]` on `studio_live_meter_change_updates_modulation_timeline` and verify it passes.

### Exact tested candidate and gates

- Tested source commit `73ac95c618ef9b3d5c5bcea3914bf200c16766cb` (tree `bad1f3560f9f044effe49c3882d4c9e255e8f7c6`), based on main `eddcb11b81a10fb8faa1d24fe48c216ee61f56c8`; report-only commit follows. Draft PR [#228](https://github.com/TheGoldiestGoldy/Rusty/pull/228).
- Exact candidate gates: format `evidence/270-final-fmt.log` pass; workspace `evidence/264-final-workspace.log` **2,295 passed / 0 failed / 65 ignored across 43 summaries** under private XDG/null audio/Xvfb and `RUST_MIN_STACK=16777216`; strict workspace all-targets Clippy `evidence/263-final-clippy.log` pass; release `rt_no_alloc` `evidence/265-final-rt-release.log` **84 passed / 0 failed / 1 ignored**; scripts tests `evidence/266-final-scripts-tests.log` **25 passed**; license `evidence/267-final-license.log` pass; notices `evidence/268-final-notices.log` empty pass; `git diff --check` `evidence/269-final-diff-check.log` pass; release UI build `evidence/271-final-release-ui.log` pass; copied binary version `evidence/272-final-binary-version.log` **`Rusty v0.1.0-dev (73ac95c618ef)`**; `--check-project` `evidence/273-final-check-project.log` pass.
- Three original untracked 2026-12-13 checkpoint reports remain untracked and byte-identical. No reserved/420/460 source edit, self-review, merge, installation, chart publication or physical listening was performed.

### Remaining priorities after this repair

1. Supervisor: transfer the live modulation-timeline hook (`252-live-modulation-timeline-hook.patch` / `live-modulation-timeline-hook-request.md`), unignore `studio_live_meter_change_updates_modulation_timeline`, and run focused plus full exact-head gates on the combined candidate.
2. Fresh independent read-only review of the repaired head and hosted CI; merge/install/physical listening remain separate gates.
3. Existing `DelaySync` echo-time scheduling still follows opening `RackTempo`; 96 kHz parallel-route compensation dropout remains supervisor 05 and untouched.

## Follow-up · Live modulation timeline hook applied and verified (20 December 2026)

The coordinator documented the narrow transfer for the live clock-adoption hook in `05/HANDOFF.md` and `360-transfer-20261220-0006/PAUSE-HANDOFF.md`: only `crates/daw-engine/src/session/clock_update.rs` prebuilt modulation timeline and retired-Arc storage, and `crates/daw-engine/src/graph.rs::apply_session_scene_clock` replacement/retirement hook per `live-modulation-timeline-hook-request.md` / `evidence/252-live-modulation-timeline-hook.patch`. All `DelayLine`, routing, history and other graph/engine regions remain 05-reserved.

### Reconciled main and applied hook

- Merged current `origin/main` `db6b9411336a3630b7ef8ae13a7e631689144397` (PR #229 security workflow/docs/scripts only; no crate overlap) as `447c9aa`; branch now includes current main without rebasing or force.
- Applied exact hook patch `252-live-modulation-timeline-hook.patch`: `SessionSceneClockUpdate` now carries a prebuilt `Arc<RackTimeline>` and a `MAX_NODES`-capacity `old_modulation_timelines` vector; `AudioGraph::apply_session_scene_clock` replaces each node rack's timeline with an `Arc` clone and pushes any previous timeline into the returned packet for control-thread retirement. No other reserved graph/engine code was edited, and no 05 checkout was touched.
- Unignored `studio_live_meter_change_updates_modulation_timeline`; it now passes with the hook (`evidence/280-green-live-meter-hook.log` and `284-green-live-meter-after-tests.log`: 1 passed / 0 failed), confirming live 4/4→3/4 opening meter update makes frame 42000 muted at 3/4 phase `.583`.

### Added live/external, allocation and capacity coverage

All in 360-owned `crates/daw-engine/tests/modulation_timeline_rt.rs` (6 tests total, `evidence/281-green-timeline-rt-graph-hooks.log`: 6 passed / 0 failed; ramp cost median `3021.4 ns/frame` / `14.50%` of a 128-frame deadline on that run):

- `external_clock_update_replaces_modulation_timeline_for_live_playback`: real graph + engine external clock update (`SessionSceneClockUpdate::new(...).external(None)`), verifies `external_clock_applied == 7`, update callback is allocation-free, opening 4/4 frame 24000 is audible, and post-update 3/4 frame 42000 is muted.
- `graph_clock_update_is_allocation_free_and_retires_old_timeline_on_control_thread`: attaches a test-held old `Arc<RackTimeline>`, applies a live `for_meter` update under `assert_no_alloc`, verifies old `Arc` strong count remains 2 during the callback (test + retired packet, not dropped on audio thread), then drops to 1 after `Controller::collect_retired()`, and verifies the audio window flips from audible 4/4 to muted 3/4. The post-retirement render loop is also allocation-free.
- `full_scene_clock_queue_rejects_update_and_retires_applied_timeline`: fills the single-slot scene-clock queue, verifies a second `schedule_session_scene` returns `QueueError::Full`, the accepted 3/4 update still applies and retires its old timeline, and the queue accepts a later update allocation-free after retirement.
- `max_node_graph_clock_update_retires_timelines_without_allocation`: builds a graph at exactly `MAX_NODES` (546 = `4 * MAX_TRACKS + 2 + MAX_OUTPUT_PAIRS`), applies two clock updates under `assert_no_alloc`, and collects retired packets; this exercises the preallocated `old_modulation_timelines` capacity at the graph node bound.
- Existing `studio_external_clock_tests` also pass (`evidence/285-studio-external-clock-tests.log`: 3 passed / 0 failed).

### Exact tested candidate and gates

- Tested source commit `4c987f6301ee16cc87b07897b12fb555b6a8d869` (tree `2e97486a12e7c76d27871356a264bdd036e5c206`), based on merged main `db6b941`; report-only commit follows. Draft PR [#228](https://github.com/TheGoldiestGoldy/Rusty/pull/228).
- Exact candidate gates: format `evidence/293-final-fmt.log` pass; workspace `evidence/290-final-workspace.log` **2,300 passed / 0 failed / 64 ignored across 43 summaries** under private XDG/null audio/Xvfb and `RUST_MIN_STACK=16777216`; strict workspace all-targets Clippy `evidence/291-final-clippy.log` pass; release `rt_no_alloc` `evidence/292-final-rt-release.log` **84 passed / 0 failed / 1 ignored**; scripts tests `evidence/294-final-scripts-tests.log` **28 passed**; license `evidence/295-final-license.log` pass; notices `evidence/296-final-notices.log` empty pass; `git diff --check` `evidence/297-final-diff-check.log` pass; release UI build `evidence/298-final-release-ui.log` pass; copied binary version `evidence/299-final-binary-version.log` **`Rusty v0.1.0-dev (4c987f6301ee)`**; `--check-project` `evidence/300-final-check-project.log` pass.
- Three original untracked 2026-12-13 checkpoint reports remain untracked and byte-identical. No unrelated work, 05/420/460 edits, self-review, merge, installation, chart publication or physical listening was performed.

### Remaining limitations after this follow-up

- Existing `DelaySync` echo-time scheduling still uses opening `RackTempo`; this slice covers synced modulation LFOs.
- 96 kHz parallel-route compensation dropout remains assigned to supervisor 05 and was untouched.
- Fresh independent read-only review, hosted CI, merge, installation and physical listening remain external gates.

### Current-main reconciliation and final tested candidate

After the first push of this hook (`8a6db3d`), remote `main` advanced from `db6b941` to `37806de7b5a1fd43ef6168ab5c807f74ec21d3c3` (PR #213 transport/marker UI changes in `studio_views.rs` and new marker/transport files; no overlap with this hook's files). `origin/main` was merged cleanly as `192ac307ad9ab4824b642811924ca73669cdae1b` (tree `90188ef2bc9a691a41ac33108b34b09117ebe502`), and all final gates were rerun on that combined candidate:

- Final tested source commit `192ac307ad9ab4824b642811924ca73669cdae1b` (tree `90188ef2bc9a691a41ac33108b34b09117ebe502`), based on current main `37806de`; report-only commit follows.
- Format `evidence/304-merged-main-fmt.log` pass; workspace `evidence/301-merged-main-workspace.log` **2,332 passed / 0 failed / 64 ignored across 43 summaries**; strict all-targets Clippy `evidence/302-merged-main-clippy.log` pass; release `rt_no_alloc` `evidence/303-merged-main-rt-release.log` **84 passed / 0 failed / 1 ignored**; scripts `evidence/305-merged-main-scripts-tests.log` **28 passed**; license `evidence/306-merged-main-license.log` pass; notices `evidence/307-merged-main-notices.log` empty pass; `git diff --check` `evidence/308-merged-main-diff-check.log` pass; release UI build `evidence/309-merged-main-release-ui.log` pass; copied binary version `evidence/310-merged-main-binary-version.log` **`Rusty v0.1.0-dev (192ac307ad9a)`**; `--check-project` `evidence/311-merged-main-check-project.log` pass.
- Focused hook and clock evidence remains `280`/`281`/`284`/`285`; previous pre-merge full gates `290`–`300` remain historical for `4c987f6`.
- Storage at final guard: **62.02 GB / 70 GB**; three original untracked 2026-12-13 checkpoint reports remain byte-identical; no unrelated work, reserved/420/460 edits, self-review, merge, installation, chart publication or physical listening.

### Concurrent remote branch integration and final exact candidate

While this verification was in progress, Gitar automation pushed commits `5f34b33`, `62d8e91` and `da080ea` to `origin/launch/360-tempo-meter-sync`. Those commits preserve this hook and its tests while adding `GraphBuilder` timeline-construction error surfacing (`GraphError::InvalidTimeline`, `project_timeline` returning `Result<Source, TimeError>`), updating callers (`studio.rs`, `studio_external_clock.rs`, `rt_no_alloc.rs`, tests), and simplifying the independent meter oracles in `modulation_renders.rs` / `studio_beat_fx.rs`. Remote `main` also advanced to `e827398c1d3c25804e8cce2f688b42cb521c095b` (PR #226 zone-selection work in `studio_library_dnd.rs` / `studio_sampler.rs` / `studio_views.rs`).

- Merged `origin/main` `e827398` cleanly as `1443c60`, then merged remote branch head `da080ea` cleanly as `7c1e40ee4d6aa2a9c73bb520e4e6577e3dc4ea75` (tree `ee781ffe467290168fd6eebcb02a2c070a9fa143`). No conflicts; our hook, clock-update retirement tests, live regression and prior report remain present. External Gitar edits to reserved `rt_no_alloc.rs` and `GraphBuilder` error handling were preserved rather than reverted; this writer made no additional reserved edits beyond the transferred hook.
- Final tested source commit `7c1e40ee4d6aa2a9c73bb520e4e6577e3dc4ea75` (tree `ee781ffe467290168fd6eebcb02a2c070a9fa143`), based on current main `e827398` and remote Gitar head `da080ea`; report-only commit follows.
- Focused final evidence: `evidence/320-gitar-merged-timeline-rt.log` (6 passed / 0 failed; ramp median `3020.6 ns/frame`, `14.50%` of 128-frame deadline), `321-gitar-merged-modulation-renders.log` (6 passed / 1 ignored), `322-gitar-merged-rack-timeline-unit.log` (3 passed), `323-gitar-merged-live-meter.log` (1 passed), `324-gitar-merged-external-clock.log` (3 passed).
- Final exact-candidate gates: format `evidence/333-final-fmt.log` pass; workspace `evidence/330-final-workspace.log` **2,364 passed / 0 failed / 64 ignored across 43 summaries** under private XDG/null audio/Xvfb and `RUST_MIN_STACK=16777216`; strict workspace all-targets Clippy `evidence/331-final-clippy.log` pass; release `rt_no_alloc` `evidence/332-final-rt-release.log` **84 passed / 0 failed / 1 ignored**; scripts `evidence/334-final-scripts-tests.log` **28 passed**; license `evidence/335-final-license.log` pass; notices `evidence/336-final-notices.log` empty pass; `git diff --check` `evidence/337-final-diff-check.log` pass; release UI build `evidence/338-final-release-ui.log` pass; copied binary version `evidence/339-final-binary-version.log` **`Rusty v0.1.0-dev (7c1e40ee4d6a)`**; `--check-project` `evidence/340-final-check-project.log` pass.
- Storage at final guard: **62.20 GB / 70 GB**; three original untracked 2026-12-13 checkpoint reports remain untracked and byte-identical. PR #228 is open and mergeable; its ready-for-review state was changed externally, not by this writer. No self-review, merge, installation, chart publication or physical listening was performed.

## Independent review repairs and approval (21 December 2026)

Three fresh read-only Codex reviews were run through `launch-tools/review.py run` against exact pushed candidates; reviewer identity and verdict are recorded in the packet evidence (`345-resume-2bf68bd/independent-review.json`, `347-repair-798ea6c/independent-review-recheck.json`, `350-dc3ce48/independent-review-recheck2.json`, `353-3b43309/independent-review-recheck3.json`). No self-review or author approval is claimed.

### First review and repair (`2bf68bd` -> `798ea6c` / merged main `af6d984`)

- **P1 live rebuild lost followed tempo:** `compiled_export_routing` and `compiled_arrangement_schedule` always compiled the saved project map, so a live graph replacement after external-clock adoption reverted the rack timeline and schedule. Repaired with `Studio::with_playback_tempo_map` for live graph compilation, `compile_live_replacement` for graph/schedule/loop compilation, playback-map loop frames, and `compiled_playback_schedule` for live refresh; export routing remains on the saved project map. Added `studio_live_rebuild_keeps_followed_tempo_and_export_keeps_saved_tempo` with actual `Controller::replace_graph_live` and export parity (red: replacement schedule used saved frame 30000 instead of followed 35975; green: followed phase `.438` audible at frame 60000 while export keeps saved `.625` muted).
- **P2 equivalent sync boundary mismatch:** quarter divisions used continuous tick while bar divisions snapped via `frame_at_tick`. Repaired by computing one shared snapped tick before selecting the division in `RackTimeline::lfo_phase`. Added independent 110 BPM 1/4-meter before/at/after assertions across all seven synced divisions at frame 104727 (red: L16 `.999958333` instead of `0`; green: all divisions agree). Updated the mirrored loop oracle to use the continuous tick directly.
- Evidence: `345-resume-2bf68bd` (P1/P2 red/green), `346-repair-055e13b`, `347-repair-798ea6c`, `348-af6d984` (gates on source identical to final pre-second-review candidate).

### Second review and repair (`5ac5c5a` -> `dc3ce48` -> `3b43309`)

- **P1 pending-clock interleaving:** live rebuilds/refreshes could compile stale timelines while an external update was pending. Added `schedule_refresh_pending`, pending-clock deferral in `live_rebuild` and `refresh_arrangement_schedule`, and update-loop reconciliation/draining. The second review then found unreachable external targets beyond an Arrangement loop end could block both flags indefinitely. Repaired with `external_update_reachable` before queueing, pending `frame` tracking, and `settle_external_clock` cancellation (`Controller::cancel_external_clock`) so the renderer rejects the ticket and deferred edits drain. Added deterministic pending/rejection/acceptance tests plus a renderer-backed loop-wrap regression (`unreachable_external_clock_update_is_rejected_and_pending_edits_drain`: target 98000 against loop `[0,96000)` at frame 95000 settles rejected and clears both deferred edits).
- **P2 accepted schedule cache stale:** external-clock acceptance adopted the followed map but left `self.schedule` at the pre-adoption schedule, so a later edit whose compiled endpoint matched the stale cache was not submitted. Pending updates now retain the submitted `ArrangementSchedule`; acceptance commits it to `self.schedule`, rejection leaves it unchanged. Added `accepted_external_schedule_replaces_the_comparison_cache` reproducing the linear automation endpoint case (saved/edited 36025 vs accepted 48025) and verifying the edited replacement is not suppressed.
- Evidence: `349-pending-clock-repair`, `350-dc3ce48`, `351-loop-cache-repair`, `352-ca86890`, `353-3b43309`.

### Final approved candidate and gates

- **Independent verdict:** APPROVE on base `f701c55055164832e9f74d65a53e01ee02f56b18`, head `3b43309979fb46f2036a80f329552976229fe713`, tree `d52cf0e2d7a2800a698b3f105315726ea14aa5c0` (`353-3b43309/independent-review-recheck3.json`). Reviewer confirmed identity/independence and found no new blocking regression; hosted CI, installation and physical listening remain separate gates.
- **Exact candidate gates on `3b43309`:** workspace `353-3b43309/workspace.log` **2,387 passed / 0 failed / 53 ignored across 43 summaries**; strict workspace all-targets Clippy `353/clippy.log` pass; release `rt_no_alloc` `353/rt-no-alloc.log` **84 passed / 0 failed / 1 ignored**; format `353/format.log` pass; scripts `353/scripts.log` **28 passed**; license `353/licensing.log` pass; notices `353/notices.log` empty pass; `git diff --check` `353/diff.log` pass; release UI `353/release-ui.log` pass; copied binary version `353/release-version.log` **`Rusty v0.1.0-dev (3b43309979fb)`**; `--check-project` `353/check-project.log` pass.
- Report-only commit follows this candidate; merge, clean merged-main installation, launcher/worker SHA verification, menu-entry smoke and the brief handoff remain the delivery steps after review/CI. Three original untracked 2026-12-13 checkpoint reports remain byte-identical; storage at final guard was approximately 63.07 GB / 70 GB.
