# Rusty Agent Report: 2026-12-10 / launch 290 — LV2 audio, MIDI and parameters

> **Status:** Implemented and locally tested. Independent review, merge and installation are pending.
> **Workspace:** `/home/johnny/Projects/Rustie-wt/290-lv2-hosting` (branch `launch/290-lv2-hosting`, base `fd0a5fc`).
> **Agent and date:** OpenCode / DeepSeek V4.1 Flash, 10 December 2026 (Lisbon).

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| LV2 C ABI | `crates/daw-plugin-host/src/lv2_sys.rs` | Hand-written Lilv/LV2 bindings for the subset the worker uses; no bindgen. Lilv is linked from the system (`liblilv-0`, ISC). | Working |
| Discovery | `crates/daw-plugin-host/src/lv2_host.rs`, `src/main.rs` | `inspect-lv2 BUNDLE` and `scan-lv2 ROOT`; loads specifications plus a bundle, filters by bundle URI, classifies effect vs instrument by ports, reports URI/name/author/role. | Working |
| Instance/ports | `src/lv2_host.rs` | Child-only instantiation; audio, control input/output and Atom ports; mono input summed from stereo and mono output duplicated; extra audio ports ignored; unsupported required port classes rejected with the port name. | Working |
| MIDI and transport | `src/lv2_host.rs` | `atom:Sequence` with `midi:MidiEvent` at sample offsets and a `time:Position` object (`beatsPerMinute`, `bar`, `barBeat`, `speed`); hand-built 8-byte-aligned Atom events. | Working |
| URID/options/worker/log | `src/lv2_host.rs`, `src/lv2_log_shim.c`, `build.rs` | URID map/unmap, sample-rate and block-length options, bounded/fixed block-length features, worker schedule with a dedicated non-RT thread and `work_response`/`end_run` on the run thread, and a C-variadic log shim with a bounded message budget. | Working |
| Parameters | `src/lv2_host.rs`, `src/lv2_stream.rs` | Control input ports are normalized 0..1, sent to the UI through the existing parameter list/report protocol; toggled/integer ports are stepped; `notOnGUI` is hidden. Control changes apply at the next block (LV2 control ports are block-rate). | Working |
| State | `src/lv2_host.rs`, `src/lv2_stream.rs` | POD state save/restore through `state:interface` with a bounded self-describing blob; state requests are answered on the existing control-packet path. | Working (file-backed paths remain brief 300) |
| Worker protocol | `src/lv2_stream.rs`, `src/main.rs` | `stream-lv2-effect` and `stream-lv2-instrument` use the same opcode/transport/audio/MIDI/parameter/status/report protocol as the CLAP and VST3 workers. The LV2 path uses the pipe bridge (512-frame fallback), not shared memory. | Working |
| UI | `crates/daw-ui/src/studio_plugin_discovery.rs`, `studio_browser.rs`, `studio_plugin_render.rs`, `studio_live_plugins.rs`, `studio_plugin_editors.rs`, `studio.rs` | `.lv2` bundles are inspectable, listed and assignable as live effects/instruments; project Save now tags LV2 state; LV2 editors are declined with a clear status; offline export is explicitly refused until brief 300. | Working / UI not manually clicked |
| State format | `crates/daw-core/src/plugin_state.rs` | `FORMAT_LV2 = "lv2"` accepted by the validated blob; CLAP/VST3 still reject each other and LV2. | Working |
| Tests/fixtures | `crates/daw-plugin-host/tests/lv2_fixture.rs`, `tests/fixtures/05-lv2/` | Adopted the verified C fixture and added stereo, unsupported-port, crash, hang, log and worker URIs. Nine integration tests spawn the real worker. | 9 passed |
| Packaging/docs | `.github/workflows/ci.yml`, `docs/DEPENDENCIES.md`, `THIRD_PARTY_LICENSES.txt`, `docs/FEATURE_MATRIX.md`, `docs/KNOWN_LIMITATIONS.md`, `CHANGELOG.md`, `scripts/generate-third-party-notices.py` | CI installs `liblilv-dev` and `lv2-dev`; dependency inventory records Lilv/LV2; feature/limitation rows updated. | Updated |

## 2. Current state and evidence

No GUI screenshots were taken; the UI paths were compiled and unit-tested, not clicked. Observable worker and graph evidence is in `/home/johnny/.cache/rusty-build/brief290-logs/`.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Fixture C build | `agents/fixtures/05-lv2/verify.sh` (GCC) | Passed discovery, mono gain/control update, sample-offset MIDI and transport, state into a fresh instance with different URIDs |
| Format | `cargo +1.97.0 fmt --all -- --check` | Passed |
| Strict Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Workspace tests | `cargo +1.97.0 test --workspace --locked` | **1068 passed, 0 failed, 36 ignored** |
| RT allocation guard | `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | **56 passed** |
| LV2 worker tests | `cargo +1.97.0 test -p daw-plugin-host --test lv2_fixture --locked` | **9 passed** (mono, stereo, MIDI/transport, state, unsupported port, crash, hang fixture build, log, worker response) |
| Notices | `python3 scripts/generate-third-party-notices.py --check` | Passed |
| Fixture graph probes | `daw-ui --probe-live-lv2` / `--probe-live-lv2-instrument` | 400 blocks mono and stereo, 550 blocks instrument, **0 fallback/missed blocks**, 44.1 kHz, 512-frame pipe bridge |
| Real plug-ins | LSP Compressor Stereo 1.2.37 (`lsp-plugins-lv2`) and x42-dpl Stereo `x42-plugins-lv2 20260908` | 400 blocks each, **0 fallback blocks** |
| Timeout path | `daw-ui --probe-live-lv2-timeout` with the hang fixture | 120 blocks in 356 ms, peak 0.15 dry audio, 171 deadline/queue events; no hang, no callback block |
| Storage | `storage-guard.py --check` before/after | 26.22 GB before, 26.93 GB at handoff; under the 60 GB budget |

These are device-free graph renders. **No speaker, listening or physical latency verdict was measured.**

## 4. Known issues and limitations

- The LV2 path uses the pipe bridge, not the shared-memory transport; its fallback padding is 512 frames. Native editors, file-backed state (`state:mapPath`/`makePath`) and offline export are brief 300.
- Only POD state is saved; a plug-in that needs external files returns failure and the project keeps the previous state. Large state is limited to 256 KiB.
- Control-port changes are block-rate: all parameter events in a block take effect at its start, not at their sample offsets.
- Atom output events are ignored (read only in the diagnostic path); MIDI output, CV ports and patch:writable parameters are not exposed.
- An effect with zero audio input is rejected; an instrument is detected by Atom input + audio output + no audio input. A synth with audio inputs is treated as an effect.
- The UI pass is compile/unit-tested only; no manual drag, editor, save/reopen or listening acceptance.
- The LSP/x42 probes are device-free and do not prove compatibility with arbitrary release-target bundles.

## 5. What remains: next priorities

1. Independent exact-head review of the LV2 worker (FFI ownership, Atom layout, worker threading, port connection lifetimes) and of the UI/persisted-format change.
2. Brief 300: native LV2 editors (suil/X11), file-backed state paths, offline export parity, and real-project save/reopen.
3. Owner listening pass with LSP/x42 on the AIR 192|6; measure the pipe bridge padding and any plug-in latency.
4. CI on a machine with `liblilv-dev`/`lv2-dev`; the new tests skip only if those packages are missing (the CI image installs them).

## 6. Git state and deliverables

- Branch: `launch/290-lv2-hosting`, base `fd0a5fce53bd75f78cb8f89a6bd7ee3876a7bda6` (origin/main at pickup).
- Committed and pushed: yes, [PR #108](https://github.com/TheGoldiestGoldy/Rusty/pull/108) (see the handoff for the exact tested code head and the report-only head). Independent review, merge and install are pending.
- Changed paths: listed in the handoff.
- Logs: `/home/johnny/.cache/rusty-build/brief290-logs/` (`final7-workspace.log`, `final7-clippy.log`, `final7-rt.log`, `fixture-verify.log`, `probes.log`).
- No secrets; all fixture sources are original GPL-3.0-or-later test code.

**Hosted CI:** the first `check` run failed only on the crash-test stderr assertion: Lilv printed duplicate-plugin warnings before the child aborted. `World::load_bundle` now skips a second load and the test asserts no readiness plus a failed exit. Local final gates are green; the hosted rerun is pending at handoff.

## 7. Next-agent handoff

Read `manual-launch/290-host-lv2-audio-midi-and-parameters.md` Resume handoff first. Re-run `storage-guard.py`, `cargo test -p daw-plugin-host --test lv2_fixture`, and the six `daw-ui` probes before changing the code. The shared `$HOME/.cache/rusty-build/target` can contain artifacts from another worktree; a targeted `cargo clean -p daw-plugin-host -p daw-ui -p daw-core -p daw-engine` before the final gates was necessary here. Independent review is mandatory before merge; installation follows only from clean merged `main`.
