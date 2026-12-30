# Rustie Agent Report: 2026-12-28 / list every plug-in in a VST3 file

> **Status:** Implemented. Heard by nobody; no hardware test.
> **Workspace:** `~/Projects/Rusty-wt/vst3-list-all`
> **Agent and date:** Claude Code, 2026-12-28

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Listing | `third_party/vst3-host/src/discovery.rs` | `list_audio_classes` lists every audio processor without creating any. It refuses a damaged `moduleinfo.json` or class count, as loading does. | Working |
| Worker | `crates/daw-plugin-host/src/{vst3_stream,main}.rs` | One line per class. Inspection still loads the default class, so a crash on load is still caught there. Clip rendering takes a class. | Working |
| Clip render | `crates/daw-ui/src/studio_plugin_render.rs` | Passes the chosen class. Before, VST3 always used the first. | Working |
| Chooser | `studio_plugins_menu.rs`, `studio_plugin_manager.rs` | Search, seven scrolling rows, names cut short; the manager's list scrolls. | Working |
| Tests | `vst3_classes.rs`, `studio_plugin_*_tests.rs`, VST3 fixture, `ci.yml` | A second, quieter fixture class, so loading the wrong one is heard. | Working |

## 2. Current state and real screenshots

Release build of `778f318a1227` on a private X screen with a private PulseAudio null sink and a blank profile. Inserted LSP's VST3 on a group track, searched `compressor stereo`, clicked it. The status line read `Compressor Stereo inserted on the track`, the card showed 48 parameters and `0 fallback blocks`. Screenshots stayed local (`/tmp/vst3-ui/`).

LSP's VST3 file (`/usr/lib/vst3/lsp-plugins.vst3`), with the release worker:

- 199 classes listed in 0.5 s, 199 different ids.
- 186 of 191 effects turned a sine into audio. Beat Breather (mono, stereo), Latency Meter and Profiler (mono, stereo) wrote a silent file.
- All 8 instruments (samplers with nothing loaded) wrote a silent file.
- None crashed or failed to load.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | GitHub CI, including the ignored VST3 tests | See the pull request checks for the final commit |
| Clippy | `cargo clippy -p daw-ui -p daw-plugin-host --all-targets -- -D warnings` | Passed locally; CI covers the workspace |
| Layout, licences | `check-source-layout.py`, `check-license-compliance.py` | Passed |
| Full local test run | `scripts/test-local.py` | Not run: Rusty's folders were near the 70 GB cap |
| Release | `cargo build --release -p daw-ui -p daw-plugin-host` | Passed |
| App launch/UI | See section 2 | Verified |
| Audio output | None | Not tested by ear |

## 4. Known issues and limitations

- The card on the track is titled with the file name (`LSP-PLUGINS`), not the chosen plug-in. LSP's CLAP file already behaved this way. Fixing it for reopened projects means saving the name in the project file.
- The render window's class list scrolls but has no search.
- `save-state-vst3` and `save-state-vst3-instrument` still load the first class. Nothing in the app calls them.
- Rubric for the chooser was not scored; it reuses the existing picker's look.

## 5. What remains: next priorities

- P1: show the chosen plug-in's name on its card.
- Owner: open the compressor's window, play music through it, and listen.

## 6. Git state and deliverables

- Branch `claude/vst3-list-all`, pull request #422. The head is the pull request's head.
- Committed: yes. Pushed: yes.
- Secret/privacy checks: no home paths, project files or recordings added.

## 7. Next-agent handoff

The VST3 fixture's classes are `6E33…797D` (level 0.5) and `5C1D…8C44` (level 0.25). Tests that need it are ignored by default and run in the CI step that has built it.
