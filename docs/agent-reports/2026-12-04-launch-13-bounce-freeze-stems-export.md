# Launch 13 · Bounce, freeze, stems and export

**Status** · Locally verified implementation on the feature branch. Independent review, merge, installation and owner listening are pending.

## 1. What changed

| Area | Source | Behavior |
|---|---|---|
| Track printing | `crates/daw-ui/src/studio_track_print.rs` and Arrangement track menus | Full-track and group bounce print the isolated pre-fader signal, create an audio track and mute the source in one undo step. Selection bounce uses a selected clip range or loop bracket. Freeze uses a hidden WAV for Arrangement playback, and Unfreeze and Flatten are undoable. |
| Export | `studio_export.rs`, `studio_export_dialog.rs`, `studio_export_formats.rs`, `studio_export_lame.rs` | Arrangement mix, stems and selected channels. WAV 16/24/float, FLAC 16/24, MP3 CBR/V0 and standard MIDI. Audio jobs offer sample-rate conversion, dither, normalization, a common whole-song tail, staging with cancellation, and measured per-file true peak and LUFS. |
| Foundations | `crates/daw-core/src/model.rs`, `crates/daw-engine/src/{offline,dither,loudness}.rs` | Preserved the two inherited feature commits. They add the optional frozen reference, unclamped offline rendering, and loudness, true-peak and dither processing. |

## 2. Current state and screenshots

The compiled UI ran under an isolated Xvfb display. The source fixture was copied into the worktree's `target/brief13-ui/fixture/` directory, and the saved project was left untouched. I used the track menu to bounce and freeze, opened the frozen channel, and used Edit → Undo twice to restore the previous one-track project. A demo export through the same UI generated three stereo 24-bit FLAC stems at 44,100 Hz with 198,450 frames each, verified with ffprobe.

Local captures are under `target/brief13-ui/` as `bounce.png`, `frozen.png`, `undo.png`, `flac-stems-dialog.png` and `export-summary.png`. The latter two stem captures were made before the summary measurement was moved after encoding. The final stem stage and post-encoding summary have automated coverage.

## 3. Verification

| Check | Command or procedure | Observed result |
|---|---|---|
| Formatting and diff | `cargo +1.97.0 fmt --all -- --check`, `rustfmt +1.97.0 --edition 2024 --check` for the four new included modules, `git diff --check` | Passed |
| Strict Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Workspace | `cargo +1.97.0 test --workspace --locked` | 749 → 754 passed, 0 failed, 20 ignored on the candidate |
| Realtime allocation | `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 38 passed |
| UI builds | `cargo +1.97.0 build --locked -p daw-ui`, `cargo +1.97.0 build --release --locked -p daw-ui` | Passed |
| Codec and routing | Targeted tests included in workspace results | 16/24-bit FLAC equals the WAV PCM. Decoded MP3 CBR and V0 correlate above 0.99 and land within 0.2 LU of −14 LUFS on the test fixture. Default stem partition matches the unclipped mix within −90 dBFS. |
| LSP CLAP | With `RUSTY_PLUGIN_WORKER` set to the worktree worker, `cargo +1.97.0 test -p daw-ui --locked studio::export_tests::real_lsp -- --ignored` and `cargo +1.97.0 test -p daw-ui --locked frozen_lsp_track_replays_the_same_samples_without_an_insert_worker -- --ignored` | Three opt-in tests passed. Freeze was sample-identical and the rebuilt frozen Arrangement graph omitted the insert worker. |
| Compatibility and notices | Frozen project fixture, `python3 scripts/generate-third-party-notices.py --check`, `python3 scripts/check-license-compliance.py`, `python3 -m unittest discover -s scripts/tests -v` | Project fixtures and notices passed. 25 compliance fixtures passed. |

## 4. Known limits

Freeze applies to Arrangement audio and MIDI tracks. Audio tracks with post-fader external inserts require unity gain, centre pan and no fader automation when frozen. Flatten requires an empty Session lane. Isolated prints reject sidechain dependencies outside the rendered track or group.

Use unnormalized float stems and a unity, empty master for reassembly of unclipped mixes. Including both a group and its children duplicates those contributions. Each stem starts fresh plug-in instances. Whole-song tail detection checks up to ten extra seconds. Folder publishing requires hard-link support. Surge XT, physical audio and listening acceptance remain open.

## 5. Try this

1. Open a saved project. Right-click a drum track, choose Render track → Bounce to new audio track, and confirm the original is muted and Undo restores it.
2. Freeze a Surge XT Arrangement track, compare sound and CPU, and unfreeze. Check the original devices return.
3. Choose File → Export → Stems → FLAC 24-bit and confirm the summary lists the selected channels.
4. Choose Mixdown → MP3 CBR at 320 kbps and normalize to −14 LUFS. Check the measured loudness in the summary.
5. Export the default stems as unnormalized WAV 32-bit float. Import them at a shared start and compare with the unclipped mix using a neutral master.

## 6. Git and evidence

The branch is `launch/13-bounce-freeze-stems-export`, based on upstream main `7aa8161` and the inherited feature checkpoint `ed5eb44`. Test logs and screenshots are local build artifacts. The launch brief records the exact pushed commit, PR and live coordinator state. The candidate contains source changes, synthetic tests and dependency notices. Personal projects, plug-in state and the local screenshots are excluded from Git.

## 7. Handoff

Independent review should bind to the PR head and inspect the persisted frozen reference, worker lifetime, LAME FFI, and staging cleanup. The additive freeze representation and dependency notices are included for owner review under the standing merge rules. Use the existing paused coordinator and merged-main install policy.
