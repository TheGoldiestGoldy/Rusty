# Rusty agent report: 2026-12-03 / launch 22a audibility and Stop

> **Status:** Independent QA and Johnny's listening acceptance remain open.
> **Agent:** OpenCode GPT-6.2 Sol, 2026-12-03.

## 1. What changed

- `crates/daw-engine/src/preview_render.rs` fits the melody, chord, bass or beat notes to the actual loaded SFZ zones, using the default articulation. It preserves the register when playable, otherwise prefers an octave shift and folds unmatched notes and velocities into the available mappings. Coincident notes folded onto the same key are deduplicated. PCM silence now fails before encoding.
- `crates/daw-engine/src/bin/render-previews.rs` and `crates/daw-core/src/preview.rs` invalidate the prior render version, reject legacy silence flags and decode the saved files on `--check`. `tools/content/PREVIEWS.md` documents the check and phrase fitting.
- `crates/daw-ui/src/studio_factory.rs` serializes Stop/Escape and the audition callback's playhead update with a single playback guard. The callback still uses `try_lock` and outputs silence if the guard is unavailable. The UI also declines legacy silence-flagged files. Click audition, drag placement and the three sample context-menu shortcuts use their existing routes.
- Regressions cover narrow key and velocity layers for melody and percussion, a digitally silent Ogg whose manifest says it is audible (`crates/daw-engine/tests/preview_cli.rs`), an in-flight callback during Stop, and a decode already ready when Escape is pressed.

## 2. Current state and screenshots

The exact release build under Xvfb/X11 at 1540×940 showed all three sample context-menu entries and an advancing ordinary sample audition while Arrangement remained at 3 tracks and 3 clips. Dragging the test sample into empty Arrangement space produced a fourth track and clip. Local evidence: `target/22a-audible-gui/sample-menu.png` and `target/22a-audible-gui/arrangement-drop.png`. A repeat transport smoke could not consistently open a float output, so Stop/Escape verification comes from the Rust regressions. The test WAV intentionally contains silence; no physical listening was performed.

## 3. Verification

The pre-fix manifest flagged 109 of 284 instrument files silent. FFmpeg decoded the previous VCSL Ball Whistle preview to digital zero and the regenerated file to 4.800 s at −6.45 dBFS peak. The first corrected run uncovered the single-key Salamander low tom (`key=43`); the final version maps SFZ percussion beats too.

- `render-previews --set factory --pack salamander-drumkit` generated all 8 previews. FFmpeg decoded the low tom to 4.800 s at −6.04 dBFS peak.
- `render-previews --set all --yes` generated the other 1,373 previews and skipped the eight fresh Salamander files. `--set all --yes --check` decoded all 1,381 successfully, with 0 stale, missing or invalid audio files. A manifest comparison confirmed the same 1,381 IDs and 109 formerly silent previews replaced, with zero silence flags. The incremental rerun skipped all 1,381 files; generated storage was 56.6 MB.
- `render-previews --set fixtures`, `--force` and `--check` in `target/22a-audibility-fixtures.Tvi9a3`: 9 files, byte-identical by SHA-256 across forced renders, 9 OK by decoded-audio validation.
- `python3 -m unittest discover -s scripts/tests -v`: 19 passed. `python3 scripts/check-license-compliance.py`, `python3 scripts/generate-third-party-notices.py --check`, and `cargo-deny --locked check` passed.
- `cargo +1.97.0 test --workspace --locked`: 703 passed, 0 failed, 16 ignored (699 passed before this follow-up).
- `cargo +1.97.0 fmt --all -- --check`, `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings`, and `git diff --check origin/main...HEAD`: passed.
- `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc`: 37 passed. `cargo +1.97.0 build --release --locked -p daw-ui` passed with `RUSTY_BUILD_REVISION=555960cf0f76`; `daw-ui --version` matched.

## 4. Known limitations

Narrow patches can collapse a chord to a single key. The 4.8-second two-bar phrase and the 20 Darbuka files' separate general-import limitation remain as recorded previously. Release packaging belongs to brief 28.

## 5. Remaining acceptance

Review the exact pushed head independently and listen on the owner's output device. Compare a VCSL narrow patch and a full-range instrument, audition the Salamander low tom and a kit, and check rapid switching, Stop/Escape, drag placement and the sample context menu.

## 6. Git and evidence

[PR #60](https://github.com/TheGoldiestGoldy/Rusty/pull/60) uses `launch/22a-factory-sound-previews`; implementation at `555960cf0f76ac2a51be3e676b92bba436f39c61` includes main `2c3952309bdaefb60a034230d3857b8a62651ad2`. Logs are in `target/22a-audibility-*.log`. The isolated generated catalog is under `target/22a-audible-catalog-555960c`; no PCM assets, personal media or generated previews are committed.

## 7. Handoff

See the launch plan's `agents/22a-factory-sound-previews.md` resume handoff. Keep this PR open until independent QA and listening acceptance are both recorded.
