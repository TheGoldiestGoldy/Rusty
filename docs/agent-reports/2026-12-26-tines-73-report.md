# Rusty Tines 73 delivery report

Implemented on the local branch `feature/tines-73` in `/workspace/Tines`. Codex, 26 December 2026 UTC. Physical audio and owner acceptance are open.

## 1. What I implemented

[Plan and device specification](../TINES_73_PLAN.md) · [Player guide](../TINES_73.md)

| Area | Files | Working behaviour |
| --- | --- | --- |
| Native bank | `crates/daw-core/src/instruments.rs`, `src/native_params/tines.rs`, `src/native_params/mod.rs` in daw-core | Stable bank ID `rusty-tines-73`, six factory presets and 16 automatable values in the existing project format. EPN-1 keeps its own ID. |
| Source recordings | `crates/daw-engine/assets/tines/`, `crates/daw-engine/build.rs` | 65 full-length stereo FLAC recordings, five velocity bands across 15 zones. Shared read-only PCM in the executable. |
| Performance | `crates/daw-engine/src/native/tines.rs`, `src/native/mod.rs`, `src/instruments.rs`, `src/graph/spatial.rs` in daw-engine | 32 voices, layered strikes, sustain, pitch bend, MIDI volume, width and program changes. Pickup, tone, drive, tremolo, spring and release through the native render path. |
| Channel | `crates/daw-ui/src/studio_tines.rs`, `studio_native_devices.rs`, `studio_devices.rs`, `studio_instruments.rs`, `studio_channel.rs`, `studio.rs` | Six preset buttons, velocity-sensitive keyboard, four pages of colour-linked controls, preset reset, edited indicator and source links. Switching to Tines bypasses the previous live instrument and keeps the track effects. |
| Credit | `CONTENT_SOURCES.json`, `FACTORY_CONTENT_LICENSES.md`, `THIRD_PARTY_CONTENT.md`, `THIRD_PARTY_NOTICES.md`, `THIRD_PARTY_LICENSES.txt`, `scripts/generate-third-party-notices.py` | The face, source tree and generated distribution notices identify the recordings and licence. |
| Regression coverage | `crates/daw-core/tests/hostile_files.rs`, `crates/daw-engine/src/native/tines_tests.rs`, `crates/daw-engine/tests/rt_no_alloc.rs`, `crates/daw-ui/src/studio_tines_tests.rs` | Loading, live edits, sound, keyboard interaction, device swaps, tails and real-time safety. |

Samples from [jRhodes3d](https://github.com/sfzinstruments/jlearman.jRhodes3d) by **Jeffrey Learman**, licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). [Pinned upstream terms](https://github.com/sfzinstruments/jlearman.jRhodes3d/blob/4508215a0ec6613a2af19d6f4dc7b329e0e7bba0/LICENSE). Rusty keeps the stereo FLAC files intact, decodes them losslessly, adapts the CC0 control mapping and adds performance controls and effects. The recordings keep their separate licence. No upstream demo clips are included. The stereo SFZ header still mentions share-alike. Learman’s later top-level licence explicitly covers sample redistribution in applications under CC BY 4.0 and the control files under CC0. The original SFZ credits [Andrew](https://github.com/esesur) and [Peter](https://github.com/peastman) for half-pedal support.

## 2. Current state and real screenshots

The compiled Linux development build ran in an isolated 1700 × 1060 X11 display with software rendering. These are crops of the channel strip in that window. The folder is `/workspace/Tines/docs/agent-reports/tines-73/`.

![Strike and 1977 Original](tines-73/strike.png)
![Action and Midnight Jazz](tines-73/action.png)
![Amp and Funk Bark](tines-73/amp.png)
![Space and Suitcase Stereo](tines-73/space.png)

Design self-assessment under the Rusty device rubric is **21/24**. Scores in rubric order are 2, 2, 1, 2, 2, 2, 2, 2, 2, 1, 2, 1. The drawings consume the same control values as the knobs. I did not instrument end-to-end frame latency. Factory names preserve title case. The blinking face is a subjective design choice. The stage shows settings and keyboard input. The output bars represent the Level setting. The label-free test disables motion and checks the four control colours on every page.

## 3. Verification

| Check | Command or procedure | Observed result |
| --- | --- | --- |
| Format | `cargo +1.97.0 fmt --all -- --check` and `git diff 058508d --check` | Passed |
| Static analysis | `cargo +1.97.0 clippy --workspace --all-targets --locked -j 2 --target-dir /tmp/clippy -- -D warnings` | Passed with warnings denied |
| Scripts | `python3 -m unittest discover -s scripts/tests` | 85 passed |
| Content | `python3 scripts/check-license-compliance.py`, `python3 scripts/check-source-layout.py`, `python3 scripts/generate-third-party-notices.py --check` | All three passed |
| Recordings | Compared each indexed FLAC against upstream at the pinned revision and each PCM byte range against independent libsndfile 16-bit stereo decoding | All 75 regions matched at 44.1 kHz, including shared samples |
| Core | `cargo test --locked -p daw-core` | 403 passed, one ignored |
| Engine | `cargo test --locked -p daw-engine --lib -- native:: native_instrument_automation_reaches_each_dsp_bank_and_keeps_manual_state` | 30 passed. Includes 880 key and velocity combinations, pedal, reset, every parameter, mono, peak and song tail coverage |
| Callback | `cargo test --release --locked -p daw-engine --test rt_no_alloc` | 99 passed including 80 concurrent instrument automation lanes. One optional timing probe ignored |
| Interface | `cargo test --locked -p daw-ui --no-run`, then the test executable with `--test-threads=2 tines every_device_shows_its_whole_face_in_its_box native --nocapture` | 35 passed. Median stage paint 84.063 µs across 64 frames in the development build |
| Launch | `cargo build --locked -p daw-ui`, `target/debug/daw-ui --check-project ../Tines-73.rusty`, then `--project` on a disposable project | Project loaded. Selected all six presets, four pages and the 16-entry automation menu. A key lit and lifted the hammer. Dragging Warm Soul velocity from 40% to 60% set the edit star. Double-click restored 40% and cleared the star |
| Audio comparison | `cargo run --locked -p daw-engine --example tines_check -- ../Tines-73.wav` | 24 s, stereo 48 kHz, 16 bit. Section peaks in dBFS were −5.38, −5.28, −5.94, −5.01, −5.69 and −5.55. A separate render linked to the release engine was byte-identical |
| Stress case | Release engine, Suitcase Stereo, MIDI keys 30 through 61 held together at velocity 97 for one second, rendering one frame at a time | Peaks 0.9822 at 44.1 kHz, 0.9789 at 48 kHz and 0.9823 at 96 kHz. All values finite. This is an offline level check. |

## 4. Known issues and limitations

- The stereo set includes Learman’s recorded EQ and doubling. Width at zero sums the channels. Rusty supplies its own effects and dynamics. The sound reflects one specific instrument and recording setup.
- The sample data increases the linked image by about 150 MiB. All instances share the table. Library cue previews use the existing native preview generator. Audition the actual instrument from its keys, a MIDI clip or the comparison WAV.
- Full-song export reserves four seconds for release and spring, including dry starting presets in case of automation. A range export ends at the chosen boundary.
- The app selected ALSA’s discard device at 48 kHz and logged timing gaps in this virtual session. No physical MIDI keyboard, sound card, headphones, latency test, installation, full workspace test run or release GUI build was verified here. The test-local wrapper could not mount its private sound directory in this environment. Targeted tests ran directly without a physical sound device.

## 5. What remains

- **P0 before release** — With a MIDI keyboard and headphones, play repeated notes, soft and hard chords and half pedal on each preset. Listen for jumps at layer boundaries, hanging notes, clicks, mono loss and uneven preset volume. Check that the release and spring decay naturally in a song export. Record the device, sample rate, buffer size and any dropouts.
- **P1** — Run the complete repository checks and release build on a supported Linux test machine. Measure first-note behaviour from a cold launch. Confirm that the binary size fits the intended package.
- **P2** — Give a player five seconds with the channel. Ask them to change a preset, find the pickup and reduce tremolo. Record any hesitation before changing the layout.

## 6. Git state and deliverables

- Base `058508dd82c7300a8e958aa1d1c2ef29ae2da13c`. Implementation HEAD `a9242f52571b1fe5d2606e7c3ffc7a7f770c45f6`. The final documentation commit adds this report, the four captures and a device registry entry. Use `git rev-parse feature/tines-73` for the packaged tip and `git diff --name-status 058508d feature/tines-73` for the exact manifest.
- Local commits only by owner request. No push, pull request, merge or installation. Review of the implementation led to fixes for swaps, keyboard ownership, mono width, peak handling, release tails and credits.
- Workspace handoff in `/workspace/` includes `Tines-73-handoff.zip`, `Tines-73.bundle`, `Tines-73.rusty`, `Tines-73.wav` and `README-Tines-73.md`. The separate `Tines-73-Linux-x86_64.tar.gz` is a development build of the UI and engine from `a9242f5`, without the external plug-in host. It requires glibc 2.39 or newer. These files stay outside Git. Only the device crops and report are under `docs/agent-reports`.
- Reviewed added text for sensitive paths and credential patterns. Captures use a disposable project with the instrument alone. Source packaging uses tracked files only.

## 7. Next-agent handoff

Read the [guide](../TINES_73.md), [plan](../TINES_73_PLAN.md) and [sample record](../../crates/daw-engine/assets/tines/README.md). Work in a dedicated checkout. The native device registry, channel and instrument routing are the main overlap points with other work. Preserve the bank ID, control indices, programme order and sample notices. Build with `cargo build --release --locked -p daw-ui -p daw-plugin-host`. Open the test project, select **channel** and press play. The comparison uses a soft C, a hard C and a sustained C major chord. Start with **1977 Original**, then alternate **Suitcase Stereo** and **Dreamy Rhodes** to check motion and the reverb tail.
