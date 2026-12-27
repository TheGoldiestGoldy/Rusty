# Rusty agent report • JUNE-6 • 27 December 2026

**Original implementation snapshot.** Codex, 2026-12-27 UTC. Worktree `/workspace/June`, branch `feature/june-6`. Hardware voicing and owner acceptance remain open.

## 1. What I implemented

| Area | Files | Observed behavior |
| --- | --- | --- |
| Registry | `crates/daw-core/src/{instruments,lib,params,native_params/mod,native_params/june}.rs` | Stable bank, parameter and reset metadata, eight original factory memories |
| Synthesis | `crates/daw-engine/src/native/{mod,june,june_tests}.rs`, `crates/daw-engine/examples/june_check.rs` | Six clocks, linked waves, shared modulation, envelopes, resonant four-pole filters and stereo chorus. Offline example renders all eight sounds or test signals |
| Host | `crates/daw-engine/src/{instruments,graph/spatial}.rs`, `crates/daw-engine/tests/rt_no_alloc.rs` | Lock-free native updates, all 29 controls under automation. Song release estimation uses the export hook shared with the concurrent Tines integration |
| App | `crates/daw-ui/src/{studio,studio_channel,studio_native_devices,studio_june,studio_june_tests,studio_graph_build,studio_instrument_sources,studio_device_strip_tests,studio_instrument_source_isolation_tests}.rs` | Compact and expanded editors, audition keyboard, track and clip automation, plug-in replacement, flat and rack export including static and automated macros |
| Documentation | `README.md`, `CHANGELOG.md`, `docs/{JUNE_6,JUNE_6_PLAN,BUILTIN_INSTRUMENTS}.md`, `.agents/skills/rusty-design/references/rusty-adaptation.md` | Playback, engineering assumptions, design card, credits and a hardware comparison procedure |

## 2. Current state and real screenshots

The captures below come from the compiled debug app under Xvfb on a disposable project. The pictured build includes the revised strip height. Subsequent changes only affect offline tail estimation and its tests.

![Compact channel strip](june-6/June-6-rack.png)

![Expanded editor](june-6/June-6.png)

![Three held audition keys](june-6/held.png)

**Face spec.** Synth • JUNE-6 • shape six voices at sunset. Cobalt drift 17 tilts the ridges. Amber drive 18 lifts the sun. Bone air 19 lifts the clouds. Ember width 20 stretches the water. Each macro has matching hover help. A fader drag updates a parameter. Held editor keys light the lamps and open the sun's mouth. No simulated engine meter. The face remains on the muted track. No extra device bypass. One blink every four seconds expires after 60 seconds of inactivity and stops with reduced motion. The compact stage is clipped to its bounds and uses vector geometry only.

**Design self-check.** 21/24. Scores in rubric order are 1, 2, 2, 1, 2, 2, 2, 2, 2, 1, 2, 2. The approved treatment reuses blue for section strips, exposes extra quick sliders, and retains hardware abbreviations. Reduced-motion equality, label-free geometry and a 64-frame paint sample were checked. Five-second comprehension needs the owner.

## 3. Verification

| Check | Observation |
| --- | --- |
| Red tests | Missing registry metadata failed before registration. Tests reproduced hostile mailbox contamination, plug-in priority, partial switch gain, and clipped saved, direct, reversed and mixed-macro tails before their fixes |
| Format and lint | `cargo +1.97.0 fmt --all -- --check` and `cargo +1.97.0 clippy --workspace --all-targets --locked --target-dir /tmp/clippy -- -D warnings` passed |
| Core | `cargo test --locked -p daw-core` recorded 410 passed, 1 ignored during implementation |
| Engine library | `cargo test --locked -p daw-engine --lib -- --test-threads=2` on the first implementation recorded 661 passed and 11 ignored. After the review fixes `cargo test --locked -p daw-engine --lib -- native:: native_instrument_automation` recorded 35 passed |
| Callback | `cargo test --release -p daw-engine --locked --test rt_no_alloc -j2` recorded 99 passed and 1 ignored, including 93 simultaneous native lanes. No physical latency measurement |
| UI and export | `DISPLAY=:92 cargo test -p daw-ui --locked -- june native every_device_shows_its_whole_face_in_its_box --nocapture --test-threads=2` recorded 38 passed including automation parity, rack tail and layout tests. Median stage paint was 101 µs in this debug run |
| Scripts | `python3 -m unittest discover -s scripts/tests` recorded 92 passed. Source layout and licence compliance passed. `git diff --check` passed |
| Local wrapper | `python3 scripts/test-local.py -p daw-ui -- june` could not mount /dev/snd in the Cloud container. Direct Cargo runs used DISPLAY=:92. Full isolated workspace run and release UI build not tested |
| Running app | `cargo build --locked -p daw-ui` passed. `target/debug/daw-ui --check-project /workspace/June-6.rusty` accepted the one-track project. Opened the test project, selected Channel and Expand, switched memory, moved HPF and cutoff, held three audition keys and closed the panel |
| Audio | The june_check example generated two 40-second stereo WAVs. Both matched byte for byte after rebuilding. The calibration saw measured 110.004 Hz, sub 54.999 Hz and unexcited resonant filter 632.428 Hz at half travel. No physical audio output, human listening or hardware match tested |
| Parallel work | Resolved the JUNE-6 changes in a detached worktree starting at the Tines integration baseline. `cargo +1.97.0 check --locked --tests -p daw-ui -p daw-engine --target-dir /tmp/clippy -j2` passed there. No combined runtime tests performed |

## 4. Known issues and limitations

The sound is a new interpretation. Filter saturation, PWM, high-pass curves, envelope timing and bucket-brigade behavior require measured comparison. Poly 2, unison, portamento, component calibration, SysEx bank import and per-key pressure are absent. The display reflects editor input. Audition lamps do not measure track voices. Song export reserves a conservative release, so a mapped maximum can leave extra silence. Fixed selection exports respect the selected range. Live MIDI program changes do not rewrite project presets. The headless backend logged timing gaps under build load. This environment cannot establish performance on a workstation.

## 5. What remains and priorities

- **P0.** Listen to the real output with a MIDI controller. Check swaps, rack routing, export tails and held-note cleanup with transport, focus loss and panic.
- **P1.** Follow the calibration procedure with a real instrument. Compare level-matched dry waves, filter, envelope, bass boost, mono compatibility and chorus movement before changing constants. Document the settings and retain only authorized recordings.
- **P2.** Check fractional scaling and owner comprehension, then revisit the remaining performance controls with the owner. No owner acceptance inferred.

## 6. Git state and deliverables

The original feature was based on `639b690a`. The integration branch `feature/june-6-integration` applies the reviewed Tines-compatible patch to `dee9c93a`. Tines 73 and JUNE-6 share the existing release-tail hook. The combined allocation test exercises 109 lanes. The results in section 3 describe the pre-integration work. See the integration PR for current checks. No new sample or code dependency.

## 7. Next-agent handoff

Preserve the two bank IDs, registration tables, release-tail plumbing and expanded allocation test. Review [the instrument guide](../JUNE_6.md) and [the acceptance plan](../JUNE_6_PLAN.md). The next comparison needs an authorized hardware reference. Passing tests and generated waveforms cannot substitute for owner listening.

### Integration review

The Tines-compatible build passed 44 focused UI tests and 51 engine tests. The release executable validated the test project and opened it under Xvfb. PR review then exposed a missing retrigger case. The new regression reproduced a recycled voice starting at full amplitude. JUNE-6 now resets the envelope and filter, keeps the oscillator clock running and fades the previous sample separately. The test covers repeated keys and pedal reassignment. See PR #414 for checks on the final revision.
