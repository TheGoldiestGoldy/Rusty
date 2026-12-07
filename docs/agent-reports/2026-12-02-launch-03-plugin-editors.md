# Rustie Agent Report: 2026-12-02 / Launch 03 plug-in editors, transport, latency

> **Status:** PR A (editor windows) implemented. PR B (transport and host extensions) follows on `launch/03b-plugin-transport`; this report is updated there.
> **Workspace:** `~/Projects/Rustie-wt/03-plugin-editors` (stacked on `launch/02-plugin-params`, PR #51)
> **Agent and date:** Claude (Opus), 2026-12-02 UTC

## 1. What I implemented (PR A)

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Wire protocol | `crates/daw-engine/src/plugin_editor.rs` | Editor commands (`OPCODE_COMMAND`), control packets without audio (`OPCODE_CONTROL`), notices (`STATUS_NOTICES`), editor state | Working, unit tested |
| Control handle | `crates/daw-engine/src/live_plugin.rs` | `LivePluginControl::{open_editor, close_editor, editor_state, editor_failure, worker_id}`; no audio-callback change | Working |
| Worker threads | `crates/daw-plugin-host/src/{worker_link.rs, clap_stream.rs, clap_host.rs}` | CLAP worker split into audio thread (stdin/stdout, processor) and main thread (instance, GUI, timers, fds, `on_main_thread`, state, value text) | Working |
| X11 window | `crates/daw-plugin-host/src/editor_window.rs` | Top-level window via pure-Rust `x11rb`: title, WM_DELETE_WINDOW, fixed or resizable size, falls back to `:0` (XWayland) when `DISPLAY` is unset | Working |
| CLAP editor | `crates/daw-plugin-host/src/clap_host.rs` | `gui` embedded via `set_parent` (floating fallback), `set_scale` from `GDK_SCALE`, `request_resize`, user resize via `adjust_size`/`set_size`, `closed`; `timer-support`, `posix-fd-support` | Working (test CLAP, LSP CLAP) |
| VST3 editor | `crates/daw-plugin-host/src/{vst3_stream.rs, vst3_editor.rs}` | Plug-in object shared behind a mutex; main thread opens `IPlugView` (X11 embed, through `vst3-host`), services `IRunLoop` at 60 Hz, follows `resizeView` | Builds; not tested with a real VST3 |
| Bridge | `crates/daw-ui/src/studio_live_plugins.rs` | Sends commands with blocks, control packets when no block flows (also serves state capture while stopped), parses notices; state answers may arrive on a later reply | Working, tested |
| UI | `crates/daw-ui/src/{studio_plugin_editors.rs, studio_channel.rs, studio_plugins_menu.rs, studio.rs}` | EDIT key on every plug-in card (instruments too), double-click on the name, Plug-ins > Show plug-in windows, CRASHED + RELOAD, window state per insert in app session only, reopened on a rebuilt worker | Working headless; owner GUI check pending |
| Test plug-in | `crates/daw-plugin-host/tests/fixtures/rusty-test-clap` | Trivial X11 editor (one child window); `create` takes 50 ms like a heavy editor | Test-only |

## 2. Current state and evidence

- LSP Limiter Stereo CLAP 1.2.37 opened in its window "Bass · Probe" under Xvfb in 170-230 ms over 5 cycles; the slowest audio block reply during open/close was 4-9 ms (debug build). Screenshot taken under Xvfb (not committed).
- The test CLAP's editor opens and closes 20 times while blocks stream in real time; no reply is later than the 512-frame bridge deadline.
- A plug-in without a GUI answers "No editor window"; audio continues.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | `cargo test --workspace --locked` | 604 → 613 passed, 0 failed, 16 ignored |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed (rustc 1.100.0; 1.97.0 not installed) |
| rt_no_alloc | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | Passed (no callback code changed in PR A) |
| Notices | `python3 scripts/generate-third-party-notices.py --check` | Passed (adds `clack-extensions`, MIT OR Apache-2.0) |
| App launch/UI | Not opened on the desktop | Not tested |
| Audio output | None heard | Not tested |

## 4. Known issues and limitations

- No real VST3 editor tested: the installed `lsp-plugins.vst3` fails to load in `vst3-host` (moduleinfo.json maps one old class to two new ones), as before this work.
- A VST3 editor shares one plug-in object with its audio thread: while a slow VST3 window builds (bounded at 100 ms per block), that insert's blocks pass dry/silent.
- Every graph rebuild restarts plug-in workers; open windows close and reopen on the new worker.
- Double-click opens the editor from the card's name, not from anywhere on the card (knobs inside the card keep their own double-click reset).
- Surge XT is not installed here; the brief's Surge "Try this" steps are for Johnny.

## 5. What remains

PR B: transport per block, CLAP `latency`/`tail`/`state`/`params`/`thread-check`/`log`, VST3 `restartComponent`, touch-to-arm from the plug-in window.

## 6. Git state and deliverables

- Branch `launch/03-plugin-editors`, base `launch/02-plugin-params` (PR #51) until #51 merges.
- No project file format change.

## 7. Next-agent handoff

Read `daw_engine::plugin_editor` for the wire additions and `daw-plugin-host/src/worker_link.rs` for the two-thread worker. PR #52 (02B automation) touches the UI automation code, not these files.
