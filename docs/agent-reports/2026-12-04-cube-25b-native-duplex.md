# Rusty agent report — Cube 25B native PipeWire duplex repair

**Status** • The repaired native-duplex candidate was freshly validated from clean checkpoint `7c1c715dfb3e4b5416f0f6bc82ed07fd48210179`. The native backend remains opt-in and is not connected to the application driver, published, installed, or hardware-accepted. This pass changed only this owned report; the source implementation and tests were preserved unchanged. The report commit is blocked by read-only shared Git metadata.

**Agent/date** • Codex, 5 December 2026 (Lisbon). Provider usage counters are not exposed in this environment; subscription usage and reset data are unknown.

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Native callback lifecycle | `crates/daw-engine/src/driver_pipewire.rs` | Unsupported callback durations now dequeue each available output buffer, mark its chunk empty, and requeue it through the existing `PortBuffer` drop path. This prevents stale output and prevents repeated unsupported callbacks from exhausting PipeWire's internal dequeued-buffer pool. | Working in private fixture |
| Fault handling | `crates/daw-engine/src/driver_pipewire.rs` | A port with no buffer yet (normal before a downstream link) is not treated as malformed. A dequeued output with unusable metadata remains withheld and latches the existing `invalid_output` fault for control-thread teardown. | Working; guarded by existing fault path |
| Regression fixture | `crates/daw-engine/tests/pipewire_duplex.rs` | The oversized-quantum case links both output channels and requires 32 repeated successful output-pair recycles, while retaining the no-nonzero-output assertion. | Passing on private PipeWire |
| Handoff evidence | `docs/agent-reports/2026-12-04-cube-25b-native-duplex.md` | Updated this report with the exact current-checkpoint validation, limitations, and local Git state. | Complete |

The source checkpoint already contains the opt-in `native-pipewire` dependency and feature. This validation pass regenerated the canonical default dependency inventory, removing an invalid hand-added optional row so the notice generator is authoritative; it did not change the default backend, device selector, or application-driver path.

## 2. Current state and real screenshots

This is an engine-only repair; no GUI changed and no screenshot was produced. The fresh private fixture observed 32 repeated 4096-frame unsupported-quantum output pairs recycled, no nonzero oversized output at the sink, distinct stereo duplex capture/playback, 50 fixed-quantum filter lifecycles, first-callback median `1.84586 ms` and maximum `2.248208 ms`, and stable client FDs `4 -> 4`. These are private-daemon callback measurements, not physical-device or speaker-latency measurements.

## 3. Verification

All commands below used Rust `1.97.0` and the requested worktree-local target directory. The fresh workspace run passed 717 tests with 0 failures and 17 ignored tests (authoritative count: 104+5+204+4+1+1+3+6+2+2+1+2+2+38+10+3+6+2+321 = 717 passed, 17 ignored).

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25B/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 fmt --all -- --check` | Passed, exit 0. |
| Workspace Clippy | `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25B/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed, exit 0. |
| Workspace tests | `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25B/target CARGO_BUILD_JOBS=2 LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe __GLX_VENDOR_LIBRARY_NAME=mesa __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json /usr/bin/xvfb-run -a /home/johnny/.cargo/bin/cargo +1.97.0 test --workspace --locked` | Passed: 717 passed, 0 failed, 17 ignored. The host emitted the known ALSA `/dev/snd/seq` unavailable message; no test failed. |
| Native Clippy | `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25B/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 clippy -p daw-engine --features native-pipewire --all-targets --locked -- -D warnings` | Passed, exit 0. |
| Release realtime allocation guard | `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25B/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc --features native-pipewire` | Passed: 40 passed, 0 failed, 0 ignored. |
| Private PipeWire fixture | `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25B/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 test -p daw-engine --locked --test pipewire_duplex --features native-pipewire -- --ignored --test-threads=1` | Passed: 1 fixture. It rejected the inherited nonexistent remote and mismatched clock, recycled 32 repeated 4096-frame output pairs, verified distinct stereo duplex, completed 50 fixed-128 lifecycle cycles, and held FDs at 4 -> 4. Fresh first-callback median was `1.84586 ms`, maximum `2.248208 ms`. |
| Feature-on dependency graph | `cargo +1.97.0 tree -p daw-engine --features native-pipewire --locked -e normal --depth 1` plus feature-on `cargo metadata` | Resolved `pipewire`, `pipewire-sys`, `libspa`, and `libspa-sys` all at 0.10.1 with declared MIT licences. Feature-on Linux prerequisites remain PipeWire development headers/pkg-config, `pipewire`, `pw-dump`, `pw-link`, and libclang. |
| Advisory query | OSV batch query for the four 0.10.1 PipeWire/libspa crates | Returned four empty result objects; no advisory IDs were reported for these exact versions. |
| Dependency notices | `env RUSTUP_TOOLCHAIN=1.97.0 python3 scripts/generate-third-party-notices.py --check` | Passed, exit 0; no notice drift. |
| Whitespace | `git diff --check af92d2d06012d103081417c59afd7e5a597d1023 HEAD` | Passed, exit 0. |

Historical candidate diagnostics recorded a Clippy failure for a Rust 1.97-incompatible `let...else` helper and an intentionally failing pre-link fixture; those source issues were corrected before this checkpoint. The fresh final candidate passed every requested command above.

No physical audio, speaker output, round-trip latency, hardware routing, or listening acceptance was performed.

## 4. Known issues and limitations

- `native-pipewire` remains opt-in and is not connected to Rusty's application driver or Settings selector.
- The unsupported-quantum repair explicitly requeues buffers that are available. A missing output buffer remains a no-output condition; a malformed dequeued buffer remains withheld and requires control-thread teardown.
- The private fixture is isolated from the session's default audio server, but it does not qualify physical-device behavior.
- The independent review that rejected `d61141b` must be repeated against the repaired checkpoint. No independent review, merge, publish, installation, or CI result is claimed here.
- PipeWire development headers/pkg-config files, `pipewire`, `pw-dump`, `pw-link`, and libclang remain feature-on Linux build/test prerequisites.
- The generated `docs/DEPENDENCIES.md` intentionally describes the default shipped graph; Cargo metadata excludes feature-only optional crates when `native-pipewire` is disabled. The feature-on graph and its MIT licences/build requirements are recorded above and were freshly inspected. Do not interpret the default inventory as claiming PipeWire ships in the default binaries.
- Retained target-directory manifests and earlier worker logs are not treated as fresh evidence for this report; the validation table above is bound to the exact current checkout and command results.

## 5. What remains: next priorities

1. Obtain an independent review against the final report commit, including the FFI lifetime, callback aliasing, buffer bounds, teardown and feature-off checks.
2. If approved, recheck the current main merge tree and protected PR checks; push `cube/25B` normally and merge only through the protected PR path.
3. Keep application-driver wiring, stable device identity, multichannel routing, XRUN reporting, physical audio, and listening trials in their later owner-gated stages.

## 6. Git state and deliverables

- Branch: `cube/25B`, starting clean at `7c1c715dfb3e4b5416f0f6bc82ed07fd48210179`; this report is the only owned path changed in this validation pass and remains uncommitted.
- Commit attempt: `git add docs/agent-reports/2026-12-04-cube-25b-native-duplex.md && git commit -m "25B: refresh native duplex validation report"` failed with exit 128 because `/home/johnny/Projects/Rustie/.git/worktrees/cube-25B/index.lock` could not be created on the read-only filesystem. No commit, push, merge, or install was performed.
- The source validation is bound to the clean starting HEAD; the report-only pending diff passes `git diff --check`. No target-directory manifest is treated as independent review evidence.
- No screenshots or external artifacts were produced. No secrets or private host paths were added to the report.

## 7. Next-agent handoff

Review the final committed report checkpoint independently, checking for the `32 output pairs recycled` line and the existing invalid-output latch. The key invariant is: every unsupported callback must return any pre-dequeued output buffer with an empty chunk; no-buffer-before-link is pending rather than an invalid mapping; malformed mapped output is still withheld and latches `invalid_output`. Keep the native backend opt-in and do not claim physical audio acceptance. The generated default dependency inventory must remain notice-clean; use the feature-on graph above for PipeWire licensing evidence.

## 5 December follow-up — recovery on one live filter

The private fixture now drives one connected adaptive duplex filter through
256 → 4096 → 256 frames. Only the recovery daemon loads the metadata module.
`pw-metadata` sets the force-quantum key on that daemon's explicit socket.
Both capture inputs and stereo outputs remain linked while the quantum changes.
The sink also checks short nonempty chunks in the oversized phase, so it can
detect stale audio from a smaller block. The test requires the same node ID
throughout, at least 32 recycled output pairs, multiple silent oversized sink
callbacks and at least three new nonzero stereo blocks after recovery.

The existing driver passed the new test without changes to callback logic.
Debug and guarded release both observed node 22, three initial stereo blocks,
32 recycled output pairs, 33 oversized sink callbacks with no nonzero samples,
and three new stereo blocks after recovery. The guarded release run checks
allocation and deallocation in the real callback. Connected startup rejection,
missing remote, mismatched rate, distinct stereo routing, fixed-quantum
negotiation and 50 lifecycle checks still run. The file-descriptor count
returned from 4 to 4.

Pinned Rust 1.97.0 workspace tests passed 717 with 17 ignored and no failures.
Release native allocation tests passed 40. Formatting, both strict Clippy
configurations, the notices check and whitespace checks passed. The private
fixture now requires `pw-metadata` alongside the existing PipeWire tools.
Local command output, source hashes and fixture-binary hashes are retained for
independent review. Fresh independent review and current-main CI remain open.
This fixture checks a private graph without hardware or listening claims.
