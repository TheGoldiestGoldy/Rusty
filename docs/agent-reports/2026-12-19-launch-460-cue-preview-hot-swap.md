# 460 — Finish cue preview and library hot-swap (launch candidate report)

**Date:** 2026-12-19 (Lisbon/UTC) · **Base:** `14329d562b85f4c0aff6f44a795413c5a35db71a` · **Branch:** `codex/rusty75-460` · **Worktree:** `/home/johnny/.codex/worktrees/rusty75-460/Rustie` · **Writer:** OpenCode Go `rusty75-460`, DeepSeek V4.1 Flash (Flash Max requested); session/usage/reset not exposed to this worker: unknown.

## 1. What I implemented

All product edits are in the exclusive browser / dedicated cue paths; no reserved file was modified. Files changed:

- `crates/daw-ui/src/studio_factory.rs`
  - Reworked the #60 `SamplePreviewer` decode worker (`decode_preview`) to measure tempo, compute waveform peaks off the UI thread, and optionally time-stretch the loop/preview to the **playing project tempo** using the merged engine `WarpedLaneClip` offline path (`prepare_preview_frames`, `tempo_match_frames`, speed = project_bpm / source_bpm, 0.5–2.0 range, pitch preserved with daw-stretch). Stopped transport / one-shots / matching or extreme ratios stay plain. `PreviewTrack` remembers the request for replay; playback remains the dedicated CPAL cue stream (`PreviewShared`), never a graph node.
  - Relabelled player fader to **CUE LEVEL** with help stating it never passes through tracks, master or rendered stems; shared factory volume still drives the cue only.
  - Cue player overlay now draws the real decoded waveform (peaks from decode worker, progress cursor) and announces tempo-match/source tempo; panel overlay height adjusted.
  - Factory rows/player use `PreviewSoundHint` (loop kind + known BPM); instrument/kit/native previews are treated as musical loops. Added `factory_row_item`, `preview_factory_row`, `toggle_factory_row_preview`, `activate_factory_row`, `factory_keyboard`, `factory_row_label`, and hot-swap/auto-preview-aware click path.
  - Tests: tempo match (90→120 BPM synthetic 1 kHz beat bursts mean spacing 24,000 frames ±128, pitch ~1 kHz), decode worker peaks/tempo, cue level scaling, **cue does not leak into rendered stem** (identical WAV bytes/sha256, synthetic 48 kHz stem + cue evidence), auto-preview off, player waveform/matched tempo rendering.
- `crates/daw-ui/src/studio_browser.rs`
  - Library toolbar row with `auto` (auto-preview toggle) and `swap` (hot-swap arm/toggle for selected drum pad or MIDI track instrument, target label in amber).
  - Focusable Library keyboard context (`library_keyboard_id`, cobalt focus ring). `library_keyboard` consumes arrows/Enter/Space/Escape while focused: arrow selection over visible rows with scroll-to-selection, Enter loads to target (`activate_library_item`), Space previews selected sample/factory row else toggles transport, Escape stops cue or releases focus. Focus requested by row/toolbar/Factory clicks; egui surrenders it when clicking elsewhere.
  - Collects visible `(id, LibraryItem)` rows for keyboard/Enter across native devices, effects, MIDI effects, plug-ins, samples, MIDI files; scroll-to-selection on rows; click flow applies hot-swap first and skips audition when consumed; auto-preview gates sample/built-in clicks.
  - Tests: Library focus enables arrow navigation and survives frames, Ctrl+F focuses search, row selection stays UI-only, existing browser geometry tests.
- `crates/daw-ui/src/studio_library_index.rs`
  - Added `HotSwapTarget::{Pad, Instrument}`, visible-row/focus/hot-swap/auto-preview fields to `LibraryState` (session UI state only, no saved format), `audition_library_sample` tempo request while playing, `toggle_library_selected_preview` for focused Space.
- `crates/daw-ui/src/studio_library_dnd.rs`
  - `toggle_hot_swap_target`, `apply_hot_swap_item`, `swap_drum_pad_sample` (single project edit, updates drum rack handle params / rebuild flag, clears kit marker and pad edit fields like existing drop), `activate_library_item` (armed swap, selected pad/sampler, selected/new track, existing drop routing), `handle_os_drop` / `os_drop_pad_at` prepared and tested for OS folder-on-Library and WAV-on-pad (wiring in reserved `studio.rs` documented below).
  - Tests: pad hot-swap one undo step/undo/redo, instrument hot-swap one undo step, Enter loads sample into selected pad, focused arrows/Enter consume keys, OS folder drop adds place, OS audio drop to selected audio track and drum pad (one undo), existing DnD tests.
- `crates/daw-ui/src/studio_native_devices.rs`, `crates/daw-ui/src/studio_instruments.rs`
  - Browser-only row collection into the visible-row list so built-in instrument/preset and SoundFont rack rows join arrow/Enter navigation (signatures accept `&mut Vec<(String, LibraryItem)>`; clippy allow on 8 args mirrors existing code).
- `crates/daw-ui/src/studio.rs`, `studio_views.rs`, mixer/Master/chain, `studio_drum_rack.rs`, `studio_presets.rs`, core/engine, 420/360 paths, `CHANGELOG.md`, `AGENTS.md`: **not edited** (see blocked hunks below).

## 2. Current state / screenshots

- Compiled release app capture (`crates/daw-ui` release built from candidate, binary sha256 `289f180a74e0ed7bb0a40caf820f6d15de0dce1458bdfc6f94bce527bdeb09bf`): `460/evidence/app-preview.png` (1600×1000 actual eframe window under Xvfb `:91`, private disposable HOME/XDG, ALSA null, unreachable Pulse/JACK, software GL). It shows the Library `auto`/`swap` toolbar, cobalt focus ring around the Library, selected `kick.wav`, bottom cue player with real waveform peaks, progress line, PLAY/LOOP and CUE LEVEL fader; status `auditioning sample`. `460/evidence/app-shot.txt` records environment and limits.
- Synthetic audio evidence: `460/evidence/stem-before-cue.wav` and `stem-with-cue.wav` (byte-identical sha256 `ee933af4484f37c20804d67cc549523d0f2f5d426374f562515ab9769505de4a`, 48,000 frames stereo float 48 kHz, peak 0.400000), `cue-output.wav` (1 kHz cue at 0.7, peak 0.350000), `cue-proof.txt`.
- Design skill (`rusty-design`) menu/pop-up review: library toolbar/cue player use existing Ember/Grid tokens (`EG_CARBON`, `EG_LINE2`, `EG_EMBER`, `EG_BONE`, `EG_COBALT` focus ring, `EG_AMBER` armed label), lowercase labels (`auto`, `swap`, `library`), real waveforms/progress, no fake state, no new colors/glyphs, no animation added. Applicable menu rubric: colour wiring 2, live readout 2, one-frame response 2, four controls/one job 2 (library actions distributed, cue player row), metaphor n/a (optional for menu), shallow navigation 2, idle life n/a, no fuzz 2, palette 2, type/copy 2, performance 2 (no idle repaint added), delight n/a — **20/20 applicable points**; screenshot above. Not a device face; no spec card required.

## 3. Verification

- Focused tests during development: `cargo +1.97.0 test -p daw-ui --locked -- factory_tests::` (26 tests), focused keyboard/focus reruns; intermediate full `daw-ui` runs 914 passed then 916 passed; all failures were test-fixture/test-assertion errors fixed before final gates (no known product-test failure remains).
- **Final gates** (`460/evidence/run-gates.sh` on tested tree via `ux19-02-budget-cargo +1.97.0`, locked shared target, private env, `RUST_MIN_STACK=16777216`; logs `gate-*.log`, `gate-summary.txt`):
  - fmt `--all -- --check`: **PASS**
  - strict Clippy `--workspace --all-targets --locked -- -D warnings`: **PASS**
  - workspace `cargo test --workspace --locked` under Xvfb/private null env: **1956 passed / 0 failed / 52 ignored** across 39 test binaries (includes the new browser/cue/hot-swap/DnD tests)
  - release `rt_no_alloc`: **79 passed / 0 failed / 1 ignored**
  - scripts unit tests: **25 passed**; licence compliance: **PASS**; notices `--check`: **PASS**; `git diff --check`: **PASS**
  - release UI build `build --release -p daw-ui --locked`: **PASS** (binary sha256 `289f180a74e0ed7bb0a40caf820f6d15de0dce1458bdfc6f94bce527bdeb09bf`)
  - storage guard: 57.21 GB before gates → 57.33 GB after (advisory cleanup review only, exit 0); pickup 57.53 GB.
- Final compiled release capture re-run on the final release binary: `460/evidence/app-preview.png` (sha256 above), `app-capture.log` `APP_ALIVE=yes`, `app-import.err` empty.
- Cue/stem behavior: synthetic test + `cue-proof.txt`; real hardware, physical listening and owner listening are **not tested / owner gate** (310 records missing installed factory `previews/` and pending owner listening). Final `task_result` counts were read directly from `gate-workspace.log` / `gate-rt.log`.
- Private isolation: every app launch/flags/tests used disposable HOME/XDG, Xvfb, ALSA null, unreachable Pulse/JACK; no normal profile, physical audio, system config, dependencies/downloads, saved format change, or other worktree touched.

## 4. Known issues and honest limitations

- **Reserved wiring not done:** OS drop helper is tested but not called from `Studio::update` (`studio.rs`, 420 dirty). OS folder-on-Library and OS WAV-on-pad require the recorded hunk; direct unit tests cover the helper, not end-to-end OS drop in the app.
- **Hot-swap UI key placement:** no edit to `studio_drum_rack.rs` (420 dirty) or `studio_channel.rs` (UX18-05); swap key lives on the Library toolbar targeting the selected drum pad or MIDI track instrument. Pad/instrument replacement and undo work end-to-end from the toolbar and are tested; per-pad/per-card swap keys and preset-browser click interception need the recorded reserved hunks.
- **Tempo-matched preview:** matches loops/musical previews while transport plays using detected or known BPM; no beat-phase alignment to the playhead (speed match only). Tempo detection occurs in decode worker before first play, adding latency on long files; capped by 60 s preview / warp range 0.5–2.0.
- **Keyboard focus:** while the Library owns keyboard focus, `ctx.wants_keyboard_input()` is true and the global arrangement shortcut map is suppressed; Escape releases focus or clicking elsewhere surrenders it. This is the mechanism allowing arrows/Enter/Space without editing reserved `studio.rs`. Search field still owns text input and Ctrl+F works. Visible rows exclude preset-browser rows (reserved) and folded/collapsed rows mirror the screen.
- **Waveform** is drawn in the cue player overlay and factory detail; no per-row thumbnail in the list (not added to shared `ember_grid.rs` reserved by 05).
- **Factory preview content:** installed content previews for instruments/kits missing per 310 are an installation/content gate, not repaired here; raw sample fallback works. Owner factory-preview listening remains open.
- **Audio/real hardware:** all evidence is synthetic/private; no physical output, stereo speaker, latency, listening, MIDI or OS desktop file-manager (winit/uri-list) end-to-end test.
- Real-time safety: cue stream callback unchanged (no allocations added); warp/peaks/tempo run only in decode workers; release `rt_no_alloc` passed 79/0/1.

## 5. What remains and recommended next priorities

1. Supervisor/integration apply the reserved hunks in `460/HANDOFF.md` (studio.rs drop wiring; pad/channel swap keys; presets browser hot-swap interception), then rerun focused + workspace gates on combined main.
2. Independent read-only review, exact-head CI, owner listening/factory-preview content install check under 310; real hardware/OS file-manager smoke.
3. Optional beat-phase preview alignment and per-row waveform thumbnails after reservations clear.

## 6. Git and files

- Branch `codex/rusty75-460`, base `14329d562b85f4c0aff6f44a795413c5a35db71a`, clean at pickup. Tested source commit `db36ac36211315dd0ed8e9293172134b25cd756f` (tree `3e08116b03797ca74fb73ee44bf7ee5406ee1674`), pushed and opened as draft PR https://github.com/TheGoldiestGoldy/Rusty/pull/214 (later report-only commit may advance the head; product files unchanged). No merge, install, chart write, owner message, successor dispatch or force push.
- Changed source files: `crates/daw-ui/src/{studio_browser.rs,studio_factory.rs,studio_library_dnd.rs,studio_library_index.rs,studio_native_devices.rs,studio_instruments.rs}`; report file this path; evidence under `master-plan-75-2026-12-19/460/evidence/`; handoff `460/HANDOFF.md`; brief resume handoff updated.
- Independent review remains blocked by workspace credit exhaustion; **not retried or rotated**. Supervisor owns reviewer slot after capacity returns.

## 7. Instructions for next agent

- Read `460/HANDOFF.md` (pickup + milestones + blocked hunks), `460/evidence/cue-proof.txt`, `app-shot.txt`, gates logs and numbered brief resume handoff. Recheck actual ancestry/install and any moved main before integration; combine with #211/#213/05 reservations. Do not regenerate content or download factory previews. Keep 310 owner-preview/listening open. Review focus/keyboard semantics and reserved hunks carefully; preserve the cue stream independence proof on combined tree.

## 8. Independent review repair · 2026-12-20 (Lisbon/UTC)

Fresh review of exact head `431f94d177b6dba34d97f97b5f739ec9ee0da3e1` (`460/independent-review-20261219-2206.md`) requested changes on three findings; this repair is limited to assigned browser/cue files only (`studio_factory.rs`, `studio_library_dnd.rs`, `studio_library_index.rs`). Tested source commit `bbab2c987cd493eb18f463446ac5498bf4dea49a` (tree `98e9851223f6566f5337e8b9cc64f4c91be9fd85`); this report update is docs-only and committed separately, both pushed to draft PR #214.

- **Playhead tempo:** `Studio::preview_project_bpm` now maps `playhead_frame` through `TempoMap::tick_at_frame` and `TempoMap::bpm_at` (ramp-aware) instead of reading `MusicalTime::ZERO`. `PreviewTrack` stores the row `PreviewSoundHint` and `replay_preview_request` recomputes the match at the current playhead when PLAY replays the named item. Red-first regression `preview_tempo_follows_the_playhead_across_a_tempo_change` failed on the old code (`got 120` at a 90 BPM playhead, `repair-evidence/red-tempo.log`) and passes with `replay_recomputes_the_tempo_match_at_the_current_playhead`.
- **Bounded/cancellable preview jobs:** `decode_preview_job` uses existing public `daw_engine::audio_file::decode_to_chunks` with a hard 60-second prefix stop, so long files are not fully decoded/resampled before trimming. One persistent `rusty-audition` worker with a bounded queue (one active + one latest pending) replaces detached per-click threads; newer clicks/Stop/clear cancel the running token, coalesce/drop queued work, and check cancellation between decode chunks, tempo-analysis chunks, warp setup and offline warp render blocks. `PreviewShared::render` remains lock-free/`try_lock` with no callback blocking. Red-first `long_preview_decodes_a_bounded_prefix_before_any_analysis` took 18.47 s for a 10-minute sparse WAV pre-repair and now decodes a 30-minute/14,400,000-input-frame source to the 2,880,000-frame prefix in 1.94 s debug. Measured cancellation **22.6 ms** on the 30-minute source, offline warp cancellation **9.4 ms**, 51 rapid requests coalesce with `max_active=1`/`started=2`/`cancelled=2`, pre-cancelled job does no work, and callback does not block under a held playback lock.
- **Project identity — fail closed, reserved hook:** no reliable existing project-generation identity exists (`Project` has no instance ID, `ProjectHistory` resets to 0 on install, `project_path` is not unique on same-path reopen, and same-ID/new project are indistinguishable in browser files). Exact reserved `studio.rs` hook (420-owned, not edited) beside `self.factory.previewer.clear();` at line 4696:
  ```rust
          self.input_probes.clear();
          self.factory.previewer.clear();
  +       self.library.hot_swap = None;
          self.history = ProjectHistory::new(&project);
  ```
  `install_project_at` is the shared path for open/new/demo/template/boot replacements. Regression `library_dnd_tests::hot_swap_does_not_survive_project_replacement_with_reused_track_ids` is added to assigned `studio_library_dnd.rs` with `#[ignore = "blocked on reserved studio.rs install_project_at hook (420): clear self.library.hot_swap = None; remove ignore when the hook lands"]`; running it with `--ignored` reproduces the defect (`repair-evidence/red-hot-swap.log`). Remove the ignore only with the reserved hook; no browser-side fake identity was introduced.
- **Final repair gates on `bbab2c9`** (`460/repair-evidence/run-gates.sh`, private disposable XDG/ALSA null/Xvfb, `ux19-02-budget-cargo +1.97.0`, logs `repair-evidence/gate-*.log`, `gate-summary.txt`): fmt PASS; strict Clippy workspace all-targets PASS; workspace **1965 passed / 0 failed / 53 ignored** across 39 binaries (previous 1956/0/52; +9 tests, +1 ignored blocked regression); release `rt_no_alloc` **79 passed / 0 failed / 1 ignored**; scripts **25**; licence PASS; notices PASS; diff PASS; release UI build PASS (binary sha256 `ff906f1bffa95a1ec8191fdb2a0ce3516182f809ff2c368034042a8cdcef7bdf`); storage 56.01 → 56.10 GB / 60 GB (guard advisory cleanup only). Fresh cue/stem outputs in `repair-evidence/` are byte-identical sha256 `ee933af4484f37c20804d67cc549523d0f2f5d426374f562515ab9769505de4a`; `xvfb-errors.log` empty.
- **Remaining limits:** the reserved `studio.rs` identity hook must land for stale hot-swap invalidation; preview still speed-matches without beat-phase alignment; no physical listening/hardware/OS file-manager end-to-end; supervisor owns independent recheck, current-main reconciliation, CI, merge, chart and install. No merge/install/chart/owner message/successor/force push by writer.
