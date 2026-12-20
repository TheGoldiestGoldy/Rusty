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
