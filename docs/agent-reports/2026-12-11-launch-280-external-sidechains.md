# Rusty Agent Report: 2026-12-11 / Launch 280 external plug-in sidechains

> **Status:** Implemented and locally verified; independent review, merge and install pending.
> **Workspace:** `~/Projects/Rustie-wt/280-sidechain-external-plugins`
> **Agent and date:** OpenCode / Hy4 flash, 11 December 2026 (Lisbon)

## 1. What I implemented

Brief 280 is original brief 08 item 6: the existing KEY selector and acyclic
routing now terminate on a real second CLAP input port and a VST3 aux input bus.
Primary audio and key remain separately tagged through IPC and export.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Model | `crates/daw-core/src/model.rs`, test fixtures | Optional `ClapLiveInsert.sidechain`; schema stays 9, old projects load unchanged. Current fixture/key list regenerated. | Working |
| UI | `crates/daw-ui/src/studio_sidechain.rs`, `studio_channel.rs`, `studio.rs` | KEY row on effect insert cards; plugin slots 8..16 in `KeyInputs`; routes to the node holding the insert's rack; structural edit triggers rebuild. | Working |
| Engine | `crates/daw-engine/src/{effects.rs,graph.rs,live_plugin.rs,live_shm.rs,plugin_editor.rs}` | 16 key slots, allocation-free `process_with_key`, tagged sidechain field on `LiveAudioBlock`, SHM v3 layout with per-block flag, pipe opcode `0x10`. | Working |
| Workers | `crates/daw-plugin-host/src/{clap_stream.rs,vst3_stream.rs}` | CLAP queries `clap.audio-ports` and uses stereo input port 1; VST3 activates stereo aux bus 1 before processing. Plugins without a stereo aux stay usable with a silent key. | Working |
| Fixtures/tests | `tests/fixtures/rusty-test-clap/src/lib.rs`, `tests/fixtures/rusty-test-vst3/src/lib.rs`, `tests/sidechain_transport.rs`, `tests/rt_no_alloc.rs`, `daw-engine/src/live_shm.rs`, `studio_sidechain.rs`, `studio_export.rs` | Distinguishable CLAP sidechain class and VST3 aux bus; pipe/SHM/aux tests, feedback and graph-swap tests, export alignment test, RT allocation guard, SHM layout guard. | Working |

## 2. Current state and real screenshots

No GUI capture or hardware listening was performed; this is engine, IPC and
worker work. Observable evidence is the focused test output below, including
measured PCM values from both fixtures on both transports and from playback
and export of the same keyed project.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo +1.97.0 fmt --all -- --check` | Passed |
| Strict Clippy | `rusty-cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Workspace tests | `cargo +1.97.0 test --workspace --locked` | 1090 passed, 0 failed, 37 ignored across 25 suites on the merged tree (origin/main `485dfd8`, PR #107); source test functions 1097 → 1106 before the merge |
| Realtime guards | isolated `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 56 passed, 0 failed |
| Transport fixtures | isolated `cargo +1.97.0 test -p daw-plugin-host --test sidechain_transport --locked` | 2 passed (CLAP pipe and shared memory); VST3 aux test is opt-in on a clean checkout and was run separately with `--ignored`: output `main + 2*key` = 1.25 from main 0.25 and key 0.5 |
| UI key routes | `rusty-cargo +1.97.0 test -p daw-ui sidechain --locked` | 4 passed: acyclic routes, feedback rejection, worker adoption across swap plus reload from saved project, native ghost-key regression |
| Playback/export parity | `rusty-cargo +1.97.0 test -p daw-ui keyed_external_insert --locked` | Passed: pulses stay on source frames in export and shift by the fixed 256-frame shared bridge delay in paced playback; main 0.125 and key 0.5 on both paths |
| Project fixtures | `rusty-cargo +1.97.0 test -p daw-core --test project_fixtures --locked` | 17 passed, 1 ignored |
| Licensing/notices | No `Cargo.lock` change | Not required |

Storage: 26.20 GB before launch; 28.48 GB before post-review verification;
36.38 GB peak with an isolated verification target; 33.93 GB at handoff after
removing that verified generated scratch. Ordinary builds used
`~/.cache/rusty-build/target` via `rusty-cargo`; final gates used an isolated
target under the same measured root because other lanes overwrite shared
artifacts. Evidence: `cube-sprint/orchestration/runtime/manual-280/final-gates-2026-12-11.txt`.

## 3a. Independent review and fixes

An independently conducted, read-only audit of the first pushed candidate
returned REQUEST CHANGES. All findings were fixed before this handoff:

- Blocker: a dropped key replayed the last key block forever. `process_tapped`
  now writes a fresh key (silence when disconnected) to every keyed plug-in on
  every frame; unkeyed inserts no longer carry a sidechain tag at all. New
  export assertions cover both NONE and a missing source.
- Blocker: the VST3 fixture test panicked on a clean checkout. It is now
  `#[ignore]`-guarded like the other VST3 tests and was run explicitly with
  the locally built fixture.
- Major: VST3 pipe packets without `OPCODE_SIDECHAIN` reused stale `key_audio`.
  They now clear it to zero.
- Major: key sources on audio tracks with external inserts were tapped before
  those inserts. `add_sidechain_routes` now prefers the insert-bus node when
  the source has one; a route test asserts this.
- Minor: CLAP port count must be exactly two, VST3 requires exactly two active
  stereo input buses, the VST3 fixture null-checks aux channel pointers, and
  `has_sidechain` bounds-checks the slot before indexing `KeyInputs`.

The re-review returned APPROVE WITH MINOR ISSUES and asked for a regression
test that would actually fail if the stale-key bug returned. `a_dropped_key_clears_the_next_plug_in_block`
was added in `daw-engine/src/effects.rs`: it sends a keyed block through an
adopted-style rack, drops the route, and asserts the next block's key bytes are
silent. Stale comments, the plug-in "MISSING · SILENCE" label, and the
capability note for >2 ports/buses were also corrected. The remaining
documented limitation is intra-rack key delay; the final verdict is recorded
in the numbered brief.

## 4. Known issues and limitations

- Only exactly stereo second ports/buses are wired. Mono or larger aux buses
  receive silence rather than a downmix.
- Key PDC aligns to the rack node input, not to an individual insert after
  earlier latency-producing units in the same rack.
- Compatibility is proven with the in-tree CLAP/VST3 fixtures only. No
  hardware listening, no broad plug-in certification, no physical latency
  measurement.
- SHM version 3 changes geometry; app and worker must be installed from the
  same revision.
- Key LED and host-side key gain/HPF/listen remain native-COMP-only; external
  keys go to the plug-in unchanged.

## 5. What remains: next priorities

- P0: Independent review of the tested commit for bus sizes, latency and
  worker isolation; CI checks; then merge and install from clean merged main.
- P1: Johnny's hands-on pass with a real sidechain-capable CLAP/VST3 plug-in
  (listening and audible ducking are not claimed here).
- P2: Mono/multichannel aux handling and per-insert key delay inside a mixed
  rack.

## 6. Git state and deliverables

- Branch `launch/280-sidechain-external-plugins`, starting SHA
  `fd0a5fce53bd75f78cb8f89a6bd7ee3876a7bda6`; implementation commit `5df5b27`,
  merged with `origin/main` `485dfd8` (PR #107). Final tip and push/PR state
  are recorded in the numbered brief.
- Committed; pushed state recorded in the numbered brief at exit.
- New file: `crates/daw-plugin-host/tests/sidechain_transport.rs`; new report:
  this file.
- Secrets: none added.

## 7. Next-agent handoff

Read the numbered brief `280-route-sidechains-to-external-plug-ins.md` first;
it holds the tested SHA, PR, review, merge and install state. The shared
`~/.cache/rusty-build/target` is used by other lanes, so verify that `daw-core`
and the worker binary were rebuilt from the tested SHA before trusting a test
result. Reproduce the key path with
`cargo test -p daw-plugin-host --test sidechain_transport` and the app-path
parity with `cargo test -p daw-ui keyed_external_insert`.
