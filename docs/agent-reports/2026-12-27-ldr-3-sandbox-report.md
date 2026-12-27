# Rusty agent report · 27 December 2026 · LDR-3

**Integration update** After the sandbox checks below, I integrated main at `dee9c93a` with the zbus 6.9.0 fix from #411. I kept both changelog entries and regenerated the third-party notices. Cargo-deny 0.22.2 passed advisories, bans, licences and sources on the combined tree. This resolves the dependency blocker recorded below. See the pull request for the final hosted checks. Installation and owner listening remain separate.

**PR #413 review** GitHub passed all three workflows on `c4d689a9`, including the full suite, allocation and warp gates. Follow-up tests reproduced same-pitch release, CC120, LFO timing, repeated noise, missing octave labels and three export issues on that revision. The follow-up changes preserve the original playback and bounce checks, add a note at the exclusive print boundary and check separate stems, group routing and inverted macros. The diagnostic measurements below predate the change to the noise seed. See [the pull request](https://github.com/TheGoldiestGoldy/Rusty/pull/413) for checks on the final revision.

**Current main and independent review** Main advanced to `62da1658` with the JUNE-6 synth and parallel CI. Both instruments keep their parameter counts, factory patches, routing and UI. The release allocation test now exercises 155 instrument automation lanes. The follow-up review found that arrangement loop wrap needed one outstanding MIDI gate per pitch and channel. It also found that print should release the LDR-3 branch directly in a rack. Both cases have regression tests.

**Status at the time of sandbox testing** Local implementation, pending integration and owner acceptance.

**Workspace** Isolated worktree `/workspace/LDR-3` on `codex/ldr-3-sandbox`.

**Agent and date** Codex, 2026-12-27 UTC.

## 1. What I implemented

| Area | Source paths | Result |
| --- | --- | --- |
| Identity and patches | `crates/daw-core/src/{instruments,params,lib,native_params/mod,native_params/ladder,native_params/ladder_presets}.rs` | Native bank, 46 stable parameters, 37 converted factory programs and one variation. No schema or Cargo dependency change. |
| Sound | `crates/daw-engine/src/{instruments,native/mod,native/ladder/mod,native/ladder/voice}.rs` | Three oscillators, noise, dual envelopes, glide, ladder, LFO, eight voices, MIDI, latch arpeggiator, chorus and echo. Fixed-capacity callback state, preallocated effects, per-sample timing and 1 ms voice handoff. |
| Panel | `crates/daw-ui/src/{studio,studio_channel,studio_devices,studio_instrument_sources,studio_native_devices,studio_ladder}.rs` | Seven tabs and 13 control pages. Procedural walnut, silver knobs and response diagram. Latest active cutoff and voice count, shared keyboard and preset actions. |
| Offline | `crates/daw-ui/src/{studio_automation,studio_export,studio_export_dialog,studio_track_print}.rs` | Grouped automation picker, allowance for automated release and echo, release of latched notes at the content boundary. |
| Coverage | `crates/daw-core/tests/hostile_files.rs`, `crates/daw-engine/tests/{ladder,rt_no_alloc,rt_no_alloc/native}.rs`, `crates/daw-ui/src/{studio_audition_keys_tests,studio_device_strip_tests,studio_ladder_tests}.rs` | Hostile state, rates, blocks, MIDI, callback allocations, navigation, project persistence, undo and export. |
| Documentation | `docs/LDR_3.md`, `docs/BUILTIN_INSTRUMENTS.md`, `docs/DEPENDENCIES.md`, readme, changelog, design registry, MIT text, notices and generator | Pinned upstream attribution, guide and provenance. |

## 2. Current state and real screenshots

![LDR-3 playing C4 in the compiled Linux build](images/2026-12-27-ldr-3.png)

Debug Rusty in Xvfb with a private PulseAudio null sink and a generated project. Opened Channel, expanded the strip, held C4, saw the key and 1/8 voices, released to 0/8, dragged cutoff, saw the edited marker, reset by double-click to 1.20 kHz, opened FX, oscillator three and the preset menu. The first capture identified the half-cycle triangle preview on the lowest oscillator. The screenshot is from the rebuilt source at 0e2d97c3. I verified the corrected waveform there as well as in the page test. The audio capture, knob and menu checks used the earlier smoke build at 457190f3. The export schedule fix was verified separately.

## 3. Verification

| Check | Command or procedure | Observed result |
| --- | --- | --- |
| Reference | `cargo test -p voog-dsp` in rusted-moog 4eb89e6 | 62 passed. Separate 44.1 kHz impulse probe at 5 kHz and 0.8 resonance found 38,636 nonfinite samples. |
| Diagnostics | Regenerate the normalized bank, compare bytes, round-trip a clean project through `load_project_bytes`, compare one second of A3 at velocity 114 | Table matched and all 46 values survived. Median absolute RMS difference over 37 patches after trim compensation was 0.30 dB. Glass Bell +3.16 dB, Metal FM +2.50 dB. |
| Rust format | `cargo fmt --all -- --check` and `git diff --check origin/main` | Passed. |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed with warnings denied. |
| Workspace | `python3 scripts/test-local.py` | 3,619 passed including two isolated UI retries. The 20 LV2 tests failed because pkg-config could not find lv2.pc. After adding the private pkg-config path, the same lv2_fixture test binary passed all 20 under Xvfb with sound devices hidden. 3,639 passed across both runs. No single clean full run. |
| Focused | Xvfb with hidden sound devices, smoke tests in the compiled UI, core and engine binaries | 7 editor and export tests, 3 keyboard ownership tests, 1 hostile-state test and 1 filter stability test passed. |
| Release synth | `cargo test -p daw-engine --release --locked --test ladder` | 5 passed. 38 patches at 8, 44.1, 48, 96 and 192 kHz, irregular blocks, A4 and LFO timing, latch and retrigger. |
| Release allocation | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 100 passed, 1 opt-in spatial timing probe ignored. Includes chord changes and effects. |
| Warp release gate | `cargo test -p daw-engine --release --locked --test warp_16_voice_workload -- --nocapture` | Variable. First runs showed underruns. With other builds paused the paired main run failed both warped cases, and the feature then passed all 3. Individual deadline misses occurred in both. Confirm in CI. |
| Repo | `python3 -m unittest discover -s scripts/tests`, source layout, base limits, licence compliance and generated notices | 92 Python tests passed. Layout, limits, licences and notices passed. |
| Workflow | CI-pinned actionlint and `ruby scripts/check-action-pins.rb` | Both passed. Hosted jobs not tested. |
| Build and app | `cargo build -p daw-ui --locked` under Rust 1.97.0 | Built and ran the debug UI. Rebuilt source 0e2d97c3 and verified held C4 and the corrected triangle in the app. Release UI build and installation not tested. |
| Audio | Record 48 kHz null sink while holding C4 | Nonzero output with aggregate peak 0.3631. Debug logs reported callback gaps during concurrent builds. Real output, monitoring latency and listening not tested. |

The sandbox supplied missing LV2 and Lilv development files privately. The test runner used an outer bubblewrap namespace to provide empty sound and runtime mount points. No host sound settings changed. The debug app used `RUST_MIN_STACK=16777216` after a default-stack boot attempt overflowed on the audio startup thread.

## 4. Known issues and limitations

The port intentionally differs from upstream in filter feedback, timing, arpeggiation and retrigger behavior. A fixed harmonic table can alias at high pitches. It has one part per track and mono sound on both outputs. MIDI program changes are local to the playing instance. No separate pulse-width parameter or complete standalone CC map. The voice meter reports the last rendering instance. The curve is illustrative. No physical MIDI or audio interface, owner listening, hosted CI, merge or installed build has been verified. Cargo-deny 0.22.2 failed the same zbus 5.19.0 advisory, RUSTSEC-2026-0724, in the feature and a clean checkout of 8b653f53. Bans, licences and sources passed. No suppression added.

## 5. What remains

1. **P0.** Repeat the full suite in one environment with LV2 headers and lv2.pc discoverable. Repeat the release warp command on a quiet runner and require all three workloads to pass. Check live callback stability at target buffer sizes.
2. **P1.** Compare Glass Bell, Metal FM, walnut bass and high pitches with level matching. Check sustain, rapid retriggers, arpeggiator Hold at the song end, long automated delay tails, freeze/print, nested racks, focus loss and old projects. Require owner acceptance of sound and layout.
3. **P2.** Check collapsed and narrow layouts, scaling and offscreen cost. Capture any remaining differences with the preferred theme and hardware.

## 6. Git state and deliverables

Local branch `codex/ldr-3-sandbox` on main `8b653f53036a72bc332fb828e3ce1bac4331f603`. Source revision `0e2d97c3b7f9797c629e652ed0cbc6fa98aab822`. The external bundle manifest identifies the final report commit. Local only. No PR, push, merge or installation. The full file list is available with `git diff --name-status 8b653f53 HEAD`. Inspected the diff and captures for home paths, credentials, personal metadata and project content. Used a synthetic test project, a local identity and a cropped app capture. No user media or build cache is included.

## 7. Next-agent handoff

Read `AGENTS.md`, the current Rusty design rules and `docs/LDR_3.md`. The separate LDR-3 handoff contains the bundle, patch, disposable project, audio comparisons, diagnostics, draft PR text and logs. Preserve the MIT notice and the original program order. Recheck the latest main, run the checks above and obtain an independent review of every proposed head. Get explicit publication and merge authority, verify hosted checks including DevSkim and only install a clean merged main with the documented wrapper. Verify version and launch afterward.
