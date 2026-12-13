<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Rusty launch 03A — VST3 editor contention checkpoint

> **Status:** Partial; no-dropout and correct VST3 controller ownership remain open.
> **Workspace:** `/home/johnny/Projects/Rustie-wt/03a-integration`
> **Agent:** OpenCode / GPT-6.2 Sol, 2026-12-03 (Lisbon). Usage and resets unknown.

## 1. What changed

- Integrated `main` `2c3952309bdaefb60a034230d3857b8a62651ad2` at `a77660147e019695557a16ddcc8fa7755d7309ff`. Kept both changelog sections and preserved Markdown line breaks while removing inherited trailing spaces from the layout audit.
- `crates/daw-plugin-host/src/vst3_stream.rs`: The editor command rides after the reply for its own packet, so it cannot make that packet fall back. The previous 100 ms acquisition wait and the unbounded acquisition branches for state/refresh/control are replaced with a 1 ms acquisition budget. Plain control packets need no plug-in access. With a busy editor, parameter refresh stays pending, state returns a failure reply rather than a stale snapshot, and skipped automation retains only the last value at the highest sample offset per known parameter. It is recovered at offset zero on the next processed block unless that block already sets a new value at zero.
- `CHANGELOG.md` and `docs/AUDIO_ENGINE.md` describe the remaining audible failure path. The follow-up changes no file format, dependency or license.

## 2. Current state and screenshots

Worker/protocol change; no new UI or screenshots. The existing headless Xvfb CLAP fixture exercises editor mapping/closing, control packets while stopped, and a missing display. There is no new real VST3 editor evidence: the installed LSP VST3 failed before readiness, including with the Limiter Stereo processor CID.

## 3. Verification

All Cargo checks use Rust 1.97.0. Integration baseline: `cargo +1.97.0 test --workspace --locked` → 692 passed, 0 failed, 16 ignored (`target/03a-baseline.log`). The previous draft checkpoint reported 678 passed.

| Check | Command / evidence |
|---|---|
| Workspace, requiring Xvfb | `RUSTY_REQUIRE_X11_TEST=1 cargo +1.97.0 test --workspace --locked` → 694 passed, 0 failed, 16 ignored (`target/03a-final-workspace.log`) |
| Strict Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` → passed (`target/03a-final-clippy.log`) |
| Format and notices | `cargo +1.97.0 fmt --all -- --check`; `python3 scripts/generate-third-party-notices.py --check`; `git diff --check` → passed |
| Release realtime guard | `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` → 37/37 (`target/03a-rt.log`) |
| Release build | `cargo +1.97.0 build --release --locked -p daw-ui -p daw-plugin-host` → passed (`target/03a-release.log`) |
| GUI startup | `xvfb-run -a timeout 8s target/release/daw-ui` with disposable `HOME` and no Pulse server → survived until timeout, no log output; no interactive verification |
| Installed LSP CLAP PCM | `cargo +1.97.0 test -p daw-ui --locked real_lsp_clap_limiter_processes_non_realtime_without_fallback -- --ignored` with the release worker override and disposable `HOME` → passed |
| Installed VST3 | `target/debug/daw-plugin-host stream-vst3-effect /usr/lib/vst3/lsp-plugins.vst3 48000 '' 64737020623173202020202072667563 </dev/null` → exit 1, zero readiness bytes, generic plug-in error |

No speaker/headphone listening, real VST3 after-load PCM, or hands-on desktop acceptance.

## 4. Known issues and exact split blockers

- A prompt IPC reply can still be dry for an effect or silent for an instrument. In particular, bridge late-block counts alone cannot certify this worker: its timely fallback reply is currently indistinguishable by status from ordinary processed audio. The 1 ms budget limits lock acquisition attempts; OS scheduling and third-party calls may take longer.
- `vst3-host` 0.11.1 `Plugin` owns the controller/view/run loop and the processor/buffers behind the same mutable object. The public `RealtimePluginRunner` consumes the **whole** plug-in and `RtControl` has no independent editor/controller handle. The processor-only parameter API is crate-private; `Plugin::set_parameter_at` mirrors to the controller, and the current worker also reads/formats controller parameters and calls documented main-thread-only `save_state` on the worker audio thread. An outer Rust mutex, moving the whole plug-in to the runner, or unsafe aliasing of `Plugin` cannot provide the required split.
- A split needs a host API exposing disjoint audio and main-thread ownership, including same-component controller/processor and separate-component lifetimes. Main owns editor, run loop, controller, state and teardown. Audio owns processor execution, sample-offset input queues and processor-output extraction. Agree on bounded value/gesture queues and a capture protocol with request identity and timeout semantics; preserve sample offsets and ensure teardown detaches views, quiesces processing, releases COM interfaces and unloads the module on the correct owner. Any dependency source/version or license changes require applicable review.
- **Found, not fixed:** the installed LSP VST3 bundle still does not activate in this host. Existing worker error handling deliberately hides load details.

## 5. Next milestone and acceptance

First prove the ownership contract on dual- and single-component fixtures with thread assertions. Then run sustained wet PCM against a closed-editor reference while opening and closing 20 times, including slow attach, resize, timer/fd callbacks and remove. Count worker fallbacks separately from late blocks; demand zero of both, compare wet PCM, and exercise state capture and knob changes concurrently. Require independent QA before merging.

**Owner trial after that gate:** (1) drag Surge XT VST3 onto a MIDI track; (2) open EDIT and check the title; (3) play a held note and open/close repeatedly without interruption; (4) move a plug-in knob and check that sound and the Rusty card follow; (5) save/reopen and check that state is restored with the editor closed.

## 6. Git and files

Local branch `launch/03a-integration`; source starts from verified draft [#55](https://github.com/TheGoldiestGoldy/Rusty/pull/55) head `83c7391140fb0cd9f85249e0ee749090fc98ac56` (`launch/02-plugin-params`). This report, `AGENTS.md`, `CHANGELOG.md`, `crates/daw-plugin-host/src/vst3_stream.rs` and `docs/AUDIO_ENGINE.md` comprise the contention follow-up. Logs are local under `target/`. No captured audio or personal project data. No main merge or installation.

## 7. Handoff

Use the 03A resume entry in `agents/03-plugin-editors-transport-latency.md` for exact current revision, gate results and ownership. 03B is separate.
