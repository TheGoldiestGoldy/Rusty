# Rusty agent report: 2026-12-03 / Cube 25A PipeWire audit

> **Status:** Partial: driver startup telemetry implemented; native backend and durable identity require a wider interface.
> **Workspace:** `/home/johnny/Projects/Rustie-wt/cube-25A`
> **Agent:** Codex, 2026-12-03

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Startup telemetry | `crates/daw-engine/src/driver.rs` | `AudioDriver::startup_to_first_callback()` reports elapsed monotonic time from entering `start` to the first output callback; `None` means still pending, including after the existing wait. First callback records once using an atomic, reusing the existing callback clock read. | Implemented; no UI consumer |
| Tests | `crates/daw-engine/src/driver.rs` | Tests pending, first-only, immediate callback and allocation guard. | See verification |
| Audit and contract | This report | Local PipeWire and CPAL interface evidence and next integration boundary. | Documented |

## 2. Current state and real screenshots

No UI was changed; no screenshot or physical audio measurement was made. Local `pkg-config --modversion libpipewire-0.3` reports 1.6.12, with headers under `/usr/include/pipewire-0.3` and SPA headers under `/usr/include/spa-0.2`. `pipewire`, `pw-cli`, and `pw-dump` exist; `pw-cli --version` reports compiled and linked 1.6.12. This establishes development artifacts, not a running server or usable device.

## 3. Verification

| Check | Exact command | Result |
| --- | --- | --- |
| Focused tests | `CARGO_TARGET_DIR="$PWD/target" cargo +1.97.0 test -p daw-engine --locked startup_timing --lib` | 3 passed, 0 failed, 199 filtered out; includes allocator guard for the new recording operation. |
| Format | `cargo +1.97.0 fmt --all -- --check` | Passed. |
| Whitespace | `git diff --check` | Passed. |

Rust 1.97.0 was used. Full workspace count before/after, strict Clippy, release allocation suite, release build, GUI, sound and hardware tests were not run in this bounded audit. No speaker/headphone or latency claim is made.

## 4. Known issues and limitations

- Startup timing measures entry to `start`, including device enumeration and graph/stream setup, to callback entry; it does not measure audible onset. Failed starts do not return a telemetry handle. No loading-window display exists.
- Existing output API owns a concrete CPAL `Stream`; backend selection and enumeration are CPAL-specific. Capture has separate UI implementation. A native duplex PipeWire backend, selector, lifecycle and capture clock need changes outside the permitted driver-only boundary and a dependency; none was added.
- Existing device selection uses substring display names. CPAL 0.18.2 exposes `DeviceTrait::id`: ALSA uses `pcm_id`, PulseAudio uses sink/source name, and JACK has its own IDs; these are backend-specific and do not by themselves establish physical-device persistence or cross-backend identity. Persisting and consuming a durable ID requires config, device UI and reconnect changes outside scope. No invented stable identity was added.
- PipeWire's installed `keys.h` says `object.serial` increments for each created object; it is an instance identifier, not a reliable identity after recreation. `node.name` can target a node but needs verified uniqueness and persistence; hardware identity needs properties and a collision policy.
- The installed `filter.h` documents `PW_FILTER_FLAG_RT_PROCESS` and RT-safe-only process methods. Header availability does not prove duplex routing, RT behavior, xrun visibility, or hardware support. Existing Pulse startup stall and physical output concerns remain unverified and unfixed.

## 5. What remains: next priorities

1. Agree a backend-neutral stream owner/control contract that can own CPAL or PipeWire, expose asynchronous open/first-callback/error states and close safely, and preserve output graph/control behavior. Define duplex ports and capture routing before implementation. Do not alter the default backend until acceptance.
2. Define scoped backend/device identifiers, persist migration-compatible identity plus name fallback, handle missing/ambiguous IDs without choosing an unintended device, and test rename, unplug/replug, identical devices and server restart. Treat `object.serial` as transient; verify candidate persistent hardware properties on actual hardware.
3. Implement opt-in native PipeWire with one duplex filter and RT-safe callback, correct port and latency/quantum policy; test unavailable server, allocation, 50 open/close FD counts, virtual loopback, xrun injection and hardware return. Explicitly validate separate-device drift and multichannel routing. Owner listening remains required.

## 6. Git state and deliverables

- Branch `cube/25A`, starting HEAD `d514f0f7a5e2978269291fa7417e00b32e06c4ae`; initial worktree clean.
- Changed: `crates/daw-engine/src/driver.rs`. New: `docs/agent-reports/2026-12-03-cube-25a-pipewire-audit.md`.
- No commit, push, merge, installation, dependency, schema, graph, media, lib.rs or default-backend change. No screenshots or media generated.
- This report contains only tool versions, generic source paths, and repo/worktree paths; no device inventory or personal media was captured.

## 7. Next-agent handoff

Read `agents/00-COMMON-RULES.md`, the PipeWire brief, this report and current driver before continuing. Coordinate with audio/capture owners. Do not interpret a first callback as sound or stable hotplug. Update verified-state documentation when the wider milestone materially changes.

### Resume handoff — Cube 25A

2026-12-03, Codex; usage counters and reset times unknown. Branch and HEAD above; no PR, commit or push. Shared launch-plan brief, progress and ledger are outside writable roots: coordinator should copy this checkpoint there. Local edits and exact verification are listed here. Native backend, persistent identity, UI telemetry, physical acceptance and brief integration tests remain open. Next action: review this report and `crates/daw-engine/src/driver.rs`, then agree stream ownership and durable identity contracts before widening scope.
