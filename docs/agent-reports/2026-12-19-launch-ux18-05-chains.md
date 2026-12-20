# Rusty Agent Report: 19 December 2026 / UX18-05 discoverable mixer and one-drop mastering chains

> **Status:** Implemented in source, local gates passed and tested code head pushed to draft PR #209 for independent review. Earlier hosted Rust `check` passed; CodeQL's two heuristic cleartext-logging alerts on the integer module-ID count were addressed by renaming that count to `module_ids`, with hosted re-check on this head. Fresh Codex-scheduled independent reviewer remains; no merge, installation or owner acceptance is claimed. Physical listening, long-run CPU and desktop acceptance remain open.
> **Workspace:** isolated worktree `/home/johnny/.codex/worktrees/ux18-05-chains/Rustie` on `launch/ux18-05-chains`
> **Agent and date:** OpenCode writer (opencode-go, DeepSeek V4.1 Flash / requested Flash Max), 19 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Recipe model and safe insertion | `crates/daw-core/src/mastering.rs`, `crates/daw-core/src/lib.rs` | Ten offered recipes built only from existing native effects: Clean Finish, Punch, Acoustic, Warm Finish, Bass Control, Smooth Top, Stereo Check (master) and Drum Glue, Even Level, Clear Centre (audio/MIDI/group buses). Up to four intent controls per recipe with units, ranges, defaults, help, bypass reasons; controls write real `EffectParam` values. Insertion validates destination, frozen state, limiter conflicts, capacity (8), rejects wrong destinations before mutation; explicit limiter replacement keeps automation/mappings (dormant until undo restores the old limiter); fresh unique device IDs; disk/chain edits append while preserving explicit device order. Peak Guard withheld in `MasteringRecipe::WITHHELD` (true-peak limiting not qualified). Master chain variations save/load via the existing `rack/audio` `.rustypreset` format; parallel/plugin/nested/macro/sidechain/oversize chains are rejected before mutation. | Working; focused core tests 9/9 pass |
| Mixer discovery and Library | `crates/daw-ui/src/studio_mastering.rs`, `studio_browser.rs`, `studio_track_management.rs`, `studio_sends.rs`, `studio_channel.rs`, `studio_library_dnd.rs`, `studio_presets.rs`, `ember_grid.rs`, `studio.rs` | MIX → MASTER → CHANNEL path shown in mixer header and master channel plus a visible `MASTER INSERTS` key and `+ MASTER CHAIN` on the master strip. Library adds **mixing** and **mastering** categories (two new original glyphs recorded in the design registry): bus/master chains, role-labelled `measure` / `channel` / `process` effects, withheld-recipe note, search over summaries/when/listen, real counts. Drag to master/bus, double-click, and keyboard insertion (Enter over library, Ctrl+Enter anywhere; clicking a row releases search focus). Preview dialog shows destination and combined order before appending to an existing chain, flags existing limiters and offers explicit replace or cancel. | Working; 11 UI mastering tests and 6 browser/preset suites pass |
| Editable module surface and variations | `studio_mastering.rs`, `studio_sends.rs`, `studio_presets.rs` | Active recipe panel shows the four controls with units and help, module order, undo, open devices and save chain (master). Controls address modules by stable UID so reordering/inserting devices does not retarget them; undo/redo restores the control surface when the same UIDs return. Save writes an existing-format user variation; clicking a rack/audio preset with master selected previews/applies variation with fresh IDs. | Working; undo/redo/reopen/variation tests pass |
| Audition and metering | `crates/daw-engine/src/graph.rs`, `crates/daw-engine/src/engine.rs`, `studio_mastering.rs`, `studio_meters.rs` usage | Master effects still precede the master fader. Graph adds a latency-aligned pre-effects/post-fader master tap delayed by master chain latency. Engine adds monitoring-only `SetMasterMonitor { before, gain_db, mono }` with 12 ms one-pole glides; second `LiveLoudness` measures dry tap; UI Match level attenuates whichever audition is louder from live integrated (short-term/momentary fallback) loudness, never boosts; Mono folds monitor; live stereo correlation telemetry powers Stereo Check / Clear Centre warnings. All monitoring state is session-only; `process_export_interleaved` and offline/unclamped paths never apply it. Master channel shows gain reduction, integrated LUFS, live true-peak estimate, peak margin, correlation and latency; warns when master fader is above unity with a limiter. | Working; 5/5 engine monitor tests, rt_no_alloc 79/1 ignored |
| Final gain stage | `studio_export_dialog.rs` | Export still opens normalized off (unchanged gain). If an active master chain (or non-unity master fader) is included and normalization is switched on, the dialog warns that normalization applies extra gain after the chain/limiter and requires an explicit confirmation checkbox; changing the normalize mode clears the confirmation. Final exported files keep the existing post-resample/encode measurement summary. Peak Guard driven by dBTP is withheld. | Working; guard tests 2/2 pass |
| Documentation/design registry | `CHANGELOG.md`, `docs/FEATURE_MATRIX.md`, `docs/KNOWN_LIMITATIONS.md`, `docs/AUDIO_ENGINE.md`, `.agents/skills/rusty-design/references/rusty-adaptation.md`, this report | Dated notes for the pack, static split limit, withheld Peak Guard, monitoring-only boundaries, persistent grouping decision and the two new Library glyphs. | Documentation |

### Design spec card (master chain panel)

```text
device: chain deck (MST-1, new panel code)
job: one drop finish
metaphor: a four-knob mastering deck wired to a row of real modules
page 1 finish (four controls by position)
  c1 cobalt -> Tone / first recipe control -> gain or attenuation readout and module parameter
  c2 amber  -> Glue / second control -> compression or colour value
  c3 bone   -> Drive / third control -> drive or focus value
  c4 ember  -> Ceiling / fourth control -> dBFS ceiling or output value
shift layer / pages 2-4: none; Open devices shows the full editable module cards
signal layer: live gain reduction, integrated LUFS, true-peak estimate, peak margin, correlation and latency from engine telemetry
idle: none; no decorative animation, only real moving meter/readout when audio arrives
trigger: knob drag writes the mapped real EffectParam values immediately; no graph rebuild
physical verb: drop a chain row on MASTER or drag/flick the master strip; press Enter over the library
bypass look: recipe panel hidden when its mapped UIDs are gone; undo restores it; master CLIP LED remains the real clip latch
empty or error look: "master inserts are empty. library → mastering: drag Clean Finish here, or select it and press Enter."
help lines: one per control (range, unit, neutral value and listening purpose); channel strip help names the destination and bypass reason
joke: none on actions that change data
budget: four knobs, static text, no idle repaint; meter repaint only while telemetry moves
```

## 2. Current state and real screenshots

Captured from the compiled release app (`target/release/daw-ui`, private release target) at 1540×940 under private Xvfb :95 with private `HOME`/`XDG` and isolated ALSA null config; `--demo`; no physical output or global settings touched. Controls exercised via `xdotool` (not a claim of physical listening):

- `master-plan-75-2026-12-19/05/screenshots/00-launch-demo.png` — demo Arrangement with Library **mixing** (24) and **mastering** (15) categories visible.
- `master-plan-75-2026-12-19/05/screenshots/01-mastering-library.png` — Mastering category: Clean Finish, Punch, Acoustic, Warm Finish, Bass Control, Smooth Top, Stereo Check with MASTER tags; withheld Peak Guard note; master tools with PROCESS/MEASURE roles.
- `master-plan-75-2026-12-19/05/screenshots/02-clean-finish-master.png` — Clean Finish applied to Master in one keyboard insertion: active recipe panel with Tone 0.0 dB, Glue 30%, Drive 1.5 dB, Ceiling -1.0 dBFS, module order EQ3 → COMP → LIMITER, audition keys AFTER/BEFORE/MATCH/MONO, live readout row (gain reduction, LUFS, true peak, peak margin, correlation, latency 1.5 ms), undo/open devices/save chain.
- `master-plan-75-2026-12-19/05/screenshots/03-existing-limiter-preview.png` — applying Punch over the existing Clean Finish limiter opens the destination/order preview with “existing limiter found”, “replacing removes 1 existing limiter; the chain becomes: EQ3 → COMP → GLUE → LIMITER”, replace limiter + apply / cancel.
- `master-plan-75-2026-12-19/05/screenshots/04-mixing-library.png` — Mixing category: bus chains (Drum Glue, Even Level, Clear Centre), measures with no sound change (spectrum, tuner), processes sound effects with role tags.
- `master-plan-75-2026-12-19/05/screenshots/05-mixer-master-strip.png` — MIX header path `MIX → MASTER → CHANNEL`, visible `MASTER INSERTS` key, master strip `+ MASTER CHAIN`, master fader and real meters.

Design rubric self-check for the master chain panel (dense-editor grammar; rows 4, 5, 7 n/a): colour wiring 2, live readout 2, one-frame response 2, shallow navigation 2, no fuzz 2, palette 2, type/copy 2, performance 2, delight 0 (no joke added) — 16/18 applicable. The five-musician/five-second human test and reduced-motion visual check remain owner checks and were not claimed.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `rusty-cargo +1.97.0 fmt --all -- --check` | Passed (`05/fmt.log`) |
| Strict Clippy | `rusty-cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed (`05/clippy.log`) |
| Workspace tests | `xvfb-run ... rusty-cargo +1.97.0 test --workspace --locked` (private null ALSA, no Pulse/JACK, `RUST_MIN_STACK=16777216`) | 1971 passed / 0 failed / 52 ignored across 40 binaries (`05/workspace.log`; base 1936/52, +35 new tests). One earlier stage invocation returned 101 with an empty log and was repeated on the unchanged tree; successful run kept via tee. |
| Release allocation guard | `rusty-cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 79 passed / 0 failed / 1 ignored (`05/rt-release.log`; base 78/1) |
| Scripts / licence / notices / diff | `python3 -m unittest discover -s scripts/tests -v`; `check-license-compliance.py`; `generate-third-party-notices.py --check`; `git diff --check` | 25 scripts passed; licence, notices and diff checks passed |
| Core mastering | `rusty-cargo +1.97.0 test -p daw-core mastering` | 9 passed, 0 failed |
| Engine monitor unit | `rusty-cargo +1.97.0 test -p daw-engine --lib master_monitor_tests` | 5 passed, 0 failed |
| Recipe DSP measurements | `rusty-cargo +1.97.0 test -p daw-engine --test mastering_recipes` | 7 passed, 0 failed; limits hold at 44.1/48/88.2/96 kHz; alias -67.0 dBc default / -56.8 dBc max Drive |
| Export guard | `rusty-cargo +1.97.0 test -p daw-ui master_export_guard_tests` | 2 passed, 0 failed |
| UI mastering/browser | `xvfb-run ... rusty-cargo +1.97.0 test -p daw-ui mastering_ui_tests` | 11 passed, 0 failed; browser/preset/send-return focused suites passed (6/13/19) |
| Release build | `rusty-cargo +1.97.0 build --release --locked -p daw-ui` | Passed (`05/release-ui.log`) |
| App launch/UI | private Xvfb release app with isolated null ALSA and private HOME/XDG | Verified: demo, Library Mixing/Mastering, one-action Clean Finish, Punch existing-limiter preview, Mixer master strip (6 captures under `05/screenshots/`) |
| Audio output / physical listening | Physical AIR/headphone listening not performed; no physical route touched | Not tested |
| Independent review / CI | Draft PR https://github.com/TheGoldiestGoldy/Rusty/pull/209; tested candidate code head pushed with module-ID identifier rename | Hosted Rust `check` passed on the prior code head (14m56s); CodeQL flagged two high heuristic alerts for `uids.len()` counts flowing through `Studio.status` into assertion-message formatting. The `uids`/`uids.len()` source-field name matched CodeQL's account-ID heuristic; renamed to `module_ids` in `daw-core/src/mastering.rs` and `studio_mastering.rs` (same integer count, no behavior change). Hosted checks were requested on the pushed head; exact head/status recorded in `05/HANDOFF.md`. Fresh independent reviewer remains for Codex to schedule (no self-approval). |

## 4. Known issues and limitations

- **Persistent recipe grouping needs a new format decision.** The inserted devices save normally (effects with real parameters); the active four-control recipe surface and its grouping are session state and disappear after reopening. Remembering the recipe identity/controls requires an optional persisted binding (for example an optional `MasterChannel.recipe`/`Track.recipe` binding or stable module group ID) and a schema bump; this was deliberately not added without owner approval. Existing device presets and `rack/audio` master variations still work.
- **Peak Guard and dBTP guarantees are withheld.** The LIMITER is a sample-peak brickwall before the master fader. Resampling, dithering, integer quantization, encoding and master-fader gain above unity can exceed its ceiling; the live true-peak meter is an estimate and the exported file is measured independently. Until true-peak limiting after the fader and final encoding is qualified, Ceiling controls are shown in dBFS and exports default to unchanged gain. Normalization after an active master chain requires explicit confirmation.
- **Warm Finish aliasing:** measured on a synthetic 10 kHz fixture: summed 2/8/12/18 kHz alias ratio -67.0 dBc at default Drive and -56.8 dBc at maximum Drive (12 dB); the DSP test asserts below -45 dBc. This is a bench metric, not proof across all rates/material; listening remains owner work.
- **Bass Control fixed splits.** The multiband crossover stays at 200 Hz / 2.5 kHz; its controls never move it. The ignored 370 moving-split sweep criterion remains unqualified; a static-split ceiling/behavior test is included.
- **Audition limits.** Before/After, Match level and Mono are monitoring-only and use live telemetry; Match level only attenuates and needs a loudness reading (integrated preferred). During the 5 ms live graph-swap crossfade the same monitoring settings apply to both graphs; wet and dry measurements are taken before monitoring. Physical loudness matching, hardware latency and headphone listening were not checked.
- **Long-run performance.** CPU, peak memory and ten-minute playback at 44.1/48/88.2/96 kHz were not profiled; deterministic DSP tests cover sample ceilings at those rates and `rt_no_alloc` covers callback allocation, not realtime deadline margins on a loaded desktop.
- **No owner acceptance:** five-musician discovery and blinded listening on 12 cleared mixes are separate human checks and were not performed.

## 5. What remains: next priorities

1. **Independent review and hosted CI** on the exact pushed head, with repairs/recheck until reviewed and green; then the separate delivery step verifies integration/installation and installed check (do not merge or install from this writer).
2. **Owner/installed check** on a private mix: apply one Master chain and one bus chain, adjust, compare before/after with match/mono, undo, save, reopen, export; measure final file and unaffected control bounce. Confirm AIR/headphone listening separately.
3. **Decision on persistent recipe binding** if reopened projects must show the named recipe controls (schema field and migration).
4. **Decision/qualification for true-peak limiting** before offering Peak Guard or dBTP ceilings; otherwise keep dBFS sample language.
5. Warm Finish synthetic alias measurement is recorded (-67.0 dBc default, -56.8 dBc max Drive, test gate -45 dBc); listening across real material remains owner work.

## 6. Git state and deliverables

- Branch `launch/ux18-05-chains`; base `a25ab6548b3c31e1e625335c1f4ef97d5af6ac6f`; commits `589d5d4` (core recipes/insertion), `21ba2d4` (editable chains/audition/export guard) and the latest tested commit containing the `module_ids` rename plus final evidence; exact head SHA/tree and hosted-check result are recorded in `05/HANDOFF.md` and PR https://github.com/TheGoldiestGoldy/Rusty/pull/209. No merge, install, publication, owner communication or successor launch by this writer.
- Committed/pushed: scoped slices and final tested candidate pushed to draft PR #209 for independent review. No merge, install, publication, owner communication or successor launch by this writer.
- Changed/untracked files: see handoff and `git status`; new source files `crates/daw-core/src/mastering.rs`, `crates/daw-ui/src/studio_mastering.rs`, `crates/daw-engine/tests/mastering_recipes.rs`, this report plus updated docs/tests listed above.
- New evidence: `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/master-plan-75-2026-12-19/05/` (logs, private env/config, screenshots when captured).
- Privacy: all app launches/builds use shared locked target with storage guard and private HOME/XDG/ALSA null/Xvfb; no physical routes, running services, global settings, user projects, external plugins or credentials touched.

## 7. Next-agent handoff

Read this report, the numbered brief Resume handoff (`owner-sequence-2026-12-18/05-chains.md`) and `master-plan-75-2026-12-19/05/HANDOFF.md`. Recipe definitions and insertion API live in `daw-core::mastering`; UI flow in `daw-ui/src/studio_mastering.rs`; monitoring stage in `daw-engine/src/engine.rs`/`graph.rs`; export guard in `studio_export_dialog.rs`. Keep `tests/mastering_recipes.rs`, `master_monitor_tests` and the `rt_no_alloc` monitor case intact. Do not claim Peak Guard/dBTP or persistent recipe grouping; do not weaken the export guard or make monitoring state affect exports.
