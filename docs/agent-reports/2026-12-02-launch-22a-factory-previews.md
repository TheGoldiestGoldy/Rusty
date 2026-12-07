# Rusty Agent Report: 2026-12-02 / launch 22a factory sound previews

> **Status:** Implemented on `launch/22a-factory-sound-previews`; independent QA, merge, packaging and human listening remain open.
> **Workspace:** `/home/johnny/Projects/Rustie-wt/22a-factory-sound-previews`
> **Agent and date:** DeepSeek Flash V4.1-1017 (runtime id `deepseek-ai/DeepSeek-V4.1-Flash-1017`), 2026-12-02 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Preview contract | `crates/daw-core/src/preview.rs`, `crates/daw-core/src/lib.rs` | Stable ids, deterministic role rules, explicit `preview_role` metadata, safe relative paths, manifest schema/atomic save/load validation, SHA-256 and fingerprint helpers. | Working; unit tests |
| Demo phrases | `tools/content/demo-phrases/{lead,keys,bass,drums}.json`, `README.md` | Original two-bar 4/4 100 BPM A-minor material: melody, Am–F–C–G chords, bass line, drum beat with fill. 4.8 s musical duration. | Working; parser tests |
| Renderer | `crates/daw-engine/src/preview_render.rs`, `src/bin/render-previews.rs`, `Cargo.toml` | Real `render_offline` graph for native presets, SFZ MULTI-SAMPLER instruments, factory and synthesized drum kits; one-shots/loops use their own decoded audio. −6 dBFS normalization, fades, 48 kHz stereo Ogg Vorbis 96 kbps via `vorbis-enc`, fixed stream serial, fingerprint skip/force, atomic files/manifest, safe failure handling. | Working; fixtures rendered |
| Metadata | `crates/daw-core/src/content.rs`, `CONTENT_SOURCES.json`, `tools/content/rusty_content.py` | Optional `preview_role` on instruments, kits and assets; deterministic family/kind fallback; generator copies explicit roles. Installed older packs still work through fallback. | Working |
| Library UI/player | `crates/daw-ui/src/studio_factory.rs`, `studio_browser.rs`, `studio_native_devices.rs`, `studio.rs` | Single click selects/auditions a Factory row; generated preview when present, raw sample fallback for one-shots/loops, explicit “no preview” otherwise. Dedicated player with PLAY/STOP, LOOP, progress, item name and shared volume pinned under the credits/detail panel. Escape stops preview only when no text field is focused. Built-in preset rows click-preview; drag still loads. Project load/preview switch clears the voice. | Working; screenshots, state tests; audio not heard |
| Docs | `CHANGELOG.md`, `docs/FEATURE_MATRIX.md`, `docs/KNOWN_LIMITATIONS.md`, `docs/SCREENSHOTS.md`, `tools/content/PREVIEWS.md`, this report | Usage, schema, storage, roles, codec/licence, limits and evidence. | Complete |

No project-schema change, no `.slate.json` change, no release/install/merge.

## 2. Current state and real screenshots

Captured from the compiled debug build under Xvfb/X11 at 1280x800 and 1540x940, with a temporary fixture content root (`/tmp/opencode/22a-fixtures-root`). The system had no usable float audio output, so the player honestly reports the stream error; the screenshots prove layout and state, not sound.

- `docs/screenshots/2026-12-02-previews/factory-preview-1280x800.png`
- `docs/screenshots/2026-12-02-previews/factory-preview-1540x940.png`

The fixture batch produced 9 files (503 KB): 8 musical 4.8 s previews, one 2.8 s one-shot and one 4.0 s loop. Measured decoded peaks: −5.50 to −6.78 dBFS. `--force` rerender produced byte-identical SHA-256 for every fixture file.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Strict Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Rust tests | `cargo test --workspace --locked` | 680 passed, 0 failed, 16 ignored |
| RT allocation guard | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 37 passed, 0 failed |
| Notices | `python3 scripts/generate-third-party-notices.py --check` | Passed after regeneration for `vorbis-enc` |
| Diff whitespace | `git diff --check` | Passed |
| Fixture render | `cargo run -p daw-engine --bin render-previews -- --root /tmp/opencode/22a-fixtures-root --set fixtures` | 9 rendered, 0 skipped, 0 failed, 0 missing, 503 KB, ~18 s |
| Incremental rerun | same command again | 0 rendered, 9 skipped, 0 failed |
| Determinism | `--force` and compare `sha256sum` of all `.ogg` | Byte-identical |
| `--check` | `... --set fixtures --check` | 9 ok, 0 stale, 0 missing |
| App launch/UI | Debug build under Xvfb 1280x800 and 1540x940; clicked Factory, SHOTS, a sample row; player appeared under credits | Verified layout/state; audio not heard |
| Audio output | Xvfb ALSA/Pulse stream reported no usable float output | NOT RUN / failed in this environment |
| Project mutation | `a_preview_click_never_edits_the_project_or_compiles_a_graph` | Passed (project, undo revision, graph count and dirty unchanged) |
| Player state | loop/stop/progress and block-wrap tests | Passed |
| Missing preview | `a_missing_preview_is_reported_without_fake_player_state` | Passed |

## 4. Known issues and limitations

- Full isolated catalog render: 1,381 candidates, 0 remaining failed, 50.0 MB; `--check` reported 1,381 OK, 0 stale or missing. First pass exposed 20 WAVs with 20-byte PCM headers; the preview renderer now reuses the existing multisample WAV fallback. User content was not modified.
- No human listening. The development Xvfb output could not open a float stream, so musical quality, relative loudness and instrument-specific balance are unjudged. The owner must listen on the AIR 192|6.
- Previews are not packaged with the core content set; packaging belongs to brief 28.
- The player is a pinned overlay at the bottom of the Library. At 1280x800 it remains visible without hiding the credits button, but can overlap a very long final detail line. The progress bar fills only while playing; stopped/error states show no fake progress.
- Native preset previews play when clicked in the Instruments section; the pinned player also appears there, but a dedicated preset detail/credits panel is not added.
- One-shot previews are capped at 12 s; loops at 4.8 s (two bars at 100 BPM). Longer source material is intentionally trimmed.
- `preview_role` on installed older pack metadata is absent; the deterministic family/kind rule is used. Newly built packs can carry explicit roles.
- New dependency: `vorbis-enc` 0.1.1, BSD-3-Clause, pure Rust aoTuV port; notices and dependencies inventory regenerated.
- No schema, export-parity, real-time callback or engine render-path change; `rt_no_alloc` still passes.

## 5. What remains: next priorities

- **P0:** Independent coordinator QA and code review; verify branch ancestry and rerun the listed checks. Owner/independent listening on real output.
- **P0:** Decide whether the pinned-player placement is accepted at 1280; if not, a follow-up can reserve a fixed strip inside the Library rather than overlay.
- **P1:** Run an authorized broader batch (`--set native`, then one pack at a time) and record processed/skipped/failed/storage. Do not render all 15 GB blindly.
- **P1:** Package generated previews with the core content set in brief 28; define cleanup/versioning.
- **P2:** Optional sample waveform/detail compaction at 1280 and a dedicated player in the Instruments section.

## 6. Git state and deliverables

- Branch: `launch/22a-factory-sound-previews`
- Base: `5f677372a706b51cc421e22d9d70f7328bbe54c0` (actual `origin/main`)
- Implementation commits: `806afc0` (feature, 29 files), `539fd3a` (PR link), `5613523`/`af1e465` (status/error polish); final code head `af1e465`, docs head `a316e71`.
- PR: [#60](https://github.com/TheGoldiestGoldy/Rusty/pull/60), targeting `main`, opened after the final checks.
- Committed: yes. Pushed: yes (fast-forward branch; no force).
- Changed: `CHANGELOG.md`, `CONTENT_SOURCES.json`, `Cargo.lock`, `THIRD_PARTY_LICENSES.txt`, `docs/DEPENDENCIES.md`, `docs/FEATURE_MATRIX.md`, `docs/KNOWN_LIMITATIONS.md`, `docs/SCREENSHOTS.md`, `docs/screenshots/2026-12-02-previews/`, `crates/daw-core/src/{content,lib,preview}.rs`, `crates/daw-engine/Cargo.toml`, `crates/daw-engine/src/{lib,preview_render}.rs`, `crates/daw-engine/src/bin/render-previews.rs`, `crates/daw-ui/src/{studio,studio_browser,studio_factory,studio_native_devices}.rs`, `tools/content/PREVIEWS.md`, `tools/content/rusty_content.py`, `tools/content/demo-phrases/`.
- Privacy: screenshots show only the built-in demo project, generic factory rows and the fixture content root; no home path, personal project, credentials or private recordings.

## 7. Next-agent handoff

Read `tools/content/PREVIEWS.md` first, then `crates/daw-core/src/preview.rs` for the manifest contract. Do not change project schema. Keep the 01a Library contract: single click selects/auditions, drag inserts; do not reintroduce `+ ADD`. If 01a PR #59 integrates first, reconcile `studio_browser.rs`/`studio_native_devices.rs` and keep the pinned player. Re-run the fixture renderer and `cargo test --workspace --locked` after any merge. Preserve the isolated catalog result; do not claim human acceptance or release packaging.

## Follow-up verification (3 December 2026)

- Content builds invoke the renderer for all installed packs and native presets; renderer failure fails the build. Packaging must include the resulting preview directory.
- Preview fingerprints include the actual phrase data; tests cover changed phrase data, invalid pack rejection, build failure propagation and 20-byte PCM WAV headers.
- Found, not fixed: `decode_to_source` still rejects the 20 Darbuka WAVs in the general audio import path; the preview fallback is deliberately scoped here.
- Musical phrases are 4.8 seconds: two bars of 4/4 at the specified 100 BPM cannot also satisfy the brief’s separate 2–4 second target. One-shot truncation remains 12 seconds. The discrepancy remains explicit and needs product review.
