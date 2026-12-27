# Rustie Agent Report: 27 December 2026 / Tines 73 integration

> **Status:** Implemented and locally verified, delivered as a draft pull request. Not merged or installed. Physical listening, MIDI and latency are not tested.
> **Workspace:** `~/Projects/Rusty-wt/tines-73`, branch `feature/tines-73-integration`
> **Agent and date:** Claude Code, 26–27 December 2026

The delivery is `39774c5c4258ff7fc9486f4c66d93eb1cd221e5b`, merged onto `main` up to `74b8557`. The only conflicts were in `CHANGELOG.md` and `README.md`. The work was interrupted twice: the computer rebooted during the first run, and the second run ran out of memory while compiling (see below). At the owner's request it then also fixes a keyboard bug that was already on `main`.

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Build memory | `crates/daw-tines-pcm/`, `Cargo.toml`, `daw-engine/Cargo.toml`, `native/tines.rs` | The decoded recordings moved to a data-only crate built without optimisation. An optimised library that embeds them needs about 6.5 GB of compiler memory; the release unit-test build went past the 8 GB sandbox limit. Its peak is now 1.4 GB. | Working |
| Velocity layers | `daw-engine/src/native/tines.rs`, `daw-tines-pcm/build.rs` | The equal-power crossfade swelled by up to about 3 dB. Each pair of layers now has its correlation measured at build time, and the gains hold the power steady. Output trim 0.43 → 0.51 keeps four-note chords at velocity 96 near -6 dBFS. | Working |
| Restrikes and controls | `daw-engine/src/native/tines.rs` | A restruck key replaces its ringing voice. All Sound Off fades over 50 ms instead of cutting. Volume and width changes glide. The track's pitch-bend range now works. Stop and Seek clear the instrument, as delivered, but now keep the player's volume. | Working |
| CPU and first strike | same | Decaying filter and attack states go to zero instead of staying subnormal. A helper thread reads the recordings in when the first instrument is created. | Working |
| Library text | `daw-engine/src/native/mod.rs` | "Stage electric piano" was cut off; now "Stage piano". | Working |
| Held on-screen keys | `daw-ui/src/studio_audition_keys.rs` and its tests, `studio.rs`, `studio_instruments.rs`, `studio_lnf1.rs`, `studio_tines.rs` | With the Devices window closed, a key held in the Channel was released at the end of each frame, on PNO-1, EPN-1, SYN-1, FM-1, LNF-1 and SoundFont. Tines 73 had its own exception. Now the keyboard holding the note claims it each frame, and only an unclaimed note is released. A second view of the keyboard no longer cuts it either. | Working |
| Tests | `native/tines_tests.rs`, `daw-ui/src/studio_tines_tests.rs` | Twelve tests: the behaviour above, plus duplicate, two instances, export and undo/redo. | Working |
| Docs, credit and captures | `docs/TINES_73.md`, `docs/BUILTIN_INSTRUMENTS.md`, `docs/CODEBASE_MAP.md`, `CHANGELOG.md`, `tools/content/write_third_party_content.py`, `docs/agent-reports/tines-73-integration/` | Behaviour, the new crate and fresh captures. The recording credit in `THIRD_PARTY_CONTENT.md` is now generated, so regeneration keeps it. | Done |

The bank ID, 16 control indices, six presets and their values, 75 regions and 32-voice limit are unchanged. The licence file was restored byte for byte from the pinned upstream revision (one trailing space differed).

Samples are from [jRhodes3d](https://github.com/sfzinstruments/jlearman.jRhodes3d) by Jeffrey Learman, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The pinned upstream terms allow redistribution in software instruments. All 65 FLAC files have the same Git blob hashes as upstream revision `4508215a0ec6613a2af19d6f4dc7b329e0e7bba0`. The notice check and licence check pass.

## 2. Current state and real screenshots

Captures from the release build on a private 2× X11 display with a null sound sink:

![Strike](tines-73-integration/strike.png)
![Action](tines-73-integration/action.png)
![Amp](tines-73-integration/amp.png)
![Space](tines-73-integration/space.png)

Measured on the integrated engine:

| Measure | Result |
| --- | --- |
| First 128-frame block, recordings not in memory (48 kHz budget 2.67 ms) | 4.7–12.0 ms, 1–2 disk page faults |
| The same, 1.5 s after the instrument is created | 0.02–0.07 ms, no disk page faults |
| 32 held voices, mean of one core at 44.1 / 48 / 96 kHz | 2.7% / 2.9% / 5.7% |
| Worst block, 32 to 1024 frames | 17% (96 kHz, 32 frames) |
| 16 restrikes of one key | peak varies by at most 0.1 dB |
| Largest loudness rise per velocity step above 20 | 0.64 dB |
| Preset loudness spread on one phrase | 3.9 dB (1977 Original quietest, Dreamy Rhodes loudest) |
| Mono fold-down loss by preset | 0.1–2.1 dB |

The comparison WAV rendered from the plain merge was byte-identical to the supplied one. With the fixes, section peaks are -6.51, -5.64, -6.12, -5.68, -4.20 and -4.81 dBFS (supplied: -5.38, -5.28, -5.94, -5.01, -5.69, -5.55). Section RMS moves between -0.9 and +1.3 dB. No sample reaches full scale.

## 3. Verification

Rust 1.97.0, as CI uses, unless noted.

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Rust tests, before review | `python3 scripts/test-local.py` (debug symbols off) | 3441 passed, 0 failed. Three plug-in editor tests passed only on the runner's solo retry. |
| Engine tests, after review fixes | `cargo test --locked -p daw-engine --lib` | 667 passed, 11 ignored |
| Tines engine tests, final code | `cargo test --release --locked -p daw-engine --lib -- tines` | 16 passed |
| Tines interface tests | `cargo test --locked -p daw-ui -- tines` | 6 passed |
| Audio callback | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 99 passed, 1 ignored |
| Scripts and content | unit tests, source layout, licence compliance, both notice generators `--check` | 92 passed; all checks passed |
| Held keys, before the fix | the new `audition_keys` tests on `7c8610d` | All 3 failed: cut on PNO-1, LNF-1 and SoundFont, and by a second view. Tines 73 held. |
| Held keys, after the fix | `python3 scripts/test-local.py -p daw-ui -- audition_keys tines keyboard` | 42 passed |
| All interface tests, `a3e4491` | `python3 scripts/test-local.py -p daw-ui` | 1972 passed, 0 failed |
| Clippy and scripts, `a3e4491` | clippy, script unit tests, source layout as above | Passed; 92 script tests |
| Held key in the running app | Release build, Devices closed, PNO-1 C4 recorded from the null sink | The key stayed lit. After one second it read -40 dB, against -88 dB for a short tap. |
| Release | `cargo build --release --locked -p daw-ui -p daw-plugin-host` at `a3e4491` | Passed. `daw-ui` about 210 MB, about 157 MB of it recordings. |
| Project | `daw-ui --check-project Tines-73.rusty` | Valid |
| App UI | Release build before the review fixes, headless display | Opened the supplied project, played it, showed four pages, held an on-screen key (lit, hammer moved), switched preset, turned a knob (edited star), opened the 16-entry automation list, narrowed the window. The review fixes changed no interface code; the later keyboard fix did. |
| Audio output | Null sink only | Not tested: nobody has listened |

After the review fixes, `main` moved by plug-in host changes (`a1bcc4f`). On that merge I ran clippy, the release build and the project check, not the plug-in tests. It later moved by website and progress-chart changes (`74b8557`).

An independent read-only review of `2e7ca0c` returned REQUEST_CHANGES with seven findings. All are fixed; one was a regression of mine, where Stop kept voices that returned at the next Play. The recheck approved `2493fcd` and noted that Seek reset the keyboard's volume, which `bd2a525` fixes. After that fix I ran the Tines engine tests, the audio-callback tests, clippy and the release build. The reviewer then approved `7c8610d`, and after the keyboard fix and merge, `a3e4491`, with no findings.

With the newer local Rust 1.100, clippy fails on an existing lint in `daw-stretch/tests/golden.rs`, and seven plug-in host tests cannot find their fixture library. Neither file is touched here.

## 4. Known issues and limitations

- Some recorded velocity layers are quieter than the softer layer below them. A harder strike can sound up to 2.5 dB quieter (4.4 dB as delivered). I left the recordings' balance alone.
- Preset loudness differs by up to 3.9 dB. I left the preset values alone.
- Stealing a voice past 32 leaves a small step under the new note's attack (second difference up to 0.022, against 0.011 at the 99.9th percentile of the same passage).
- A key struck immediately after the first Tines 73 is created can still wait for the disk, as can a strike after the system has evicted the pages.
- Not tried in the running app: drag and drop, racks, user presets, MIDI recording, the typing keyboard, the floating editor, reduced motion, other display scales, installation. Some have automated coverage; none of that is a hands-on check.
- Held keys were tried by hand only on PNO-1. LNF-1, SoundFont and Tines 73 are covered by tests, and the SoundFont test uses a missing bank, so no SoundFont was heard.
- Dragging across keys or changing octave while a key is held has no test; the reviewer checked both by reading.
- Changing tracks while a key is held can leave the first track's note sounding until the button comes up, if the new track's keyboard goes on holding the same note. This is as before.

## 5. What remains: next priorities

- **P0, owner:** with headphones and a MIDI keyboard, play soft to hard on several keys, repeat one key with the pedal, try half pedal and dense chords on each preset. Judge the velocity dips and preset loudness. Record device, rate, buffer and dropouts.
- **P1:** decide whether to level the velocity layers or the presets if either bothers you.
- **P2:** try the items listed as not tried above on an installed build.

## 6. Git state and deliverables

- Branch `feature/tines-73-integration`. Release code at `a3e4491da89b`; this report's commit follows it.
- Committed: yes. Draft pull request on `TheGoldiestGoldy/Rusty`. Not merged.
- Paired binaries, comparison WAV, test project and `SHA256SUMS`: `~/.cache/rusty/tines73/deliver/`. `daw-ui` SHA-256 `1e38207779b0fd0c41d8cae461064a85c86e64f0c4c542264b91e9a0b6596c35`; `daw-plugin-host` `aa2631fa60bdb6e64153b29067eb9746fe0cd1f1e35b457d8ac6155fd350afe3`; WAV `40237d049558bd371526cd7b7c19eaab6adc28b46747b9d24dca0fee1b83eb96`.
- Storage stayed within 70 GB after cleanup. My first full test run took it to 76 GB; the owner's cleanup timer and tool brought it back.
- The captures show only the instrument. No private paths or credentials were added.

## 7. Next-agent handoff

Do not build `daw-engine` with the recordings embedded in an optimised crate, and keep the `daw-tines-pcm` profile override. In a memory-limited sandbox, cap compiler jobs: a kernel out-of-memory kill takes the whole session with it. The bank ID, control order, preset order and sample notices must stay. Read the [guide](../TINES_73.md) and the [original delivery report](2026-12-26-tines-73-report.md).
