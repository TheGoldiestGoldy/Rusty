# Rustie Agent Report: 27 December 2026 / Tines 73 integration

> **Status:** Implemented and locally verified. Not pushed, merged or installed. Physical listening, MIDI and latency are not tested.
> **Workspace:** `~/Projects/Rusty-wt/tines-73`, branch `feature/tines-73-integration`
> **Agent and date:** Claude Code, 26–27 December 2026

The delivery is `39774c5c4258ff7fc9486f4c66d93eb1cd221e5b`, merged onto `main` up to `1bc07f1`. The only conflicts were in `CHANGELOG.md` and `README.md`. The work was interrupted twice: the computer rebooted during the first run, and the second run ran out of memory while compiling (see below).

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Build memory | `crates/daw-tines-pcm/`, `Cargo.toml`, `daw-engine/Cargo.toml`, `native/tines.rs` | The decoded recordings moved to a data-only crate built without optimisation. An optimised library that embeds them needs about 6.5 GB of compiler memory; the release unit-test build went past the 8 GB sandbox limit. Its peak is now 1.4 GB. | Working |
| Velocity layers | `daw-engine/src/native/tines.rs` | Linear crossfades instead of equal-power ones, which swelled by up to about 3 dB. Output trim 0.43 → 0.51 keeps four-note chords at velocity 96 near -6 dBFS. | Working |
| Restrikes and stops | same | A restruck key replaces its ringing voice. All Sound Off fades over 50 ms instead of cutting. Volume, width and tremolo restarts glide. Stop keeps the released tail. | Working |
| CPU and first strike | same | Decaying filter states go to zero instead of staying subnormal. A helper thread reads the recordings in when the first instrument is created. | Working |
| Library text | `daw-engine/src/native/mod.rs` | "Stage electric piano" was cut off; now "Stage piano". | Working |
| Tests | `native/tines_tests.rs`, `daw-ui/src/studio_tines_tests.rs` | Seven tests: the defects above, plus duplicate, two instances, export and undo/redo. | Working |
| Docs and captures | `docs/TINES_73.md`, `docs/CODEBASE_MAP.md`, `CHANGELOG.md`, `docs/agent-reports/tines-73-integration/` | Behaviour, the new crate and fresh captures. | Done |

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
| First 128-frame block, recordings not in memory (48 kHz budget 2.67 ms) | 2.2–10.7 ms, 1–2 disk page faults |
| The same, 1.5 s after the instrument is created | 0.02–0.07 ms, no disk page faults |
| 32 held voices, mean of one core at 44.1 / 48 / 96 kHz | 2.6% / 2.8% / 5.6% |
| Worst block, 32 to 1024 frames | 18% (96 kHz, 32 frames) |
| 16 restrikes of one key | peak varies by at most 0.1 dB |
| Largest loudness rise per velocity step above 20 | 0.64 dB |
| Preset loudness spread on one phrase | 3.9 dB (1977 Original quietest, Dreamy Rhodes loudest) |
| Mono fold-down loss by preset | 0.1–2.0 dB |

The comparison WAV rendered from the plain merge was byte-identical to the supplied one. With the fixes, section peaks are -6.78, -5.71, -6.35, -6.11, -4.20 and -4.79 dBFS (supplied: -5.38, -5.28, -5.94, -5.01, -5.69, -5.55). Section RMS moves between -1.1 and +1.3 dB. No sample reaches full scale.

## 3. Verification

Rust 1.97.0, as CI uses, unless noted.

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Rust tests | `python3 scripts/test-local.py` (debug symbols off) | 3441 passed, 0 failed. Three plug-in editor tests passed only on the runner's solo retry. One integration test was added afterwards and is in the row below. |
| Tines interface tests | `cargo test --locked -p daw-ui -- tines` | 6 passed |
| Audio callback | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 99 passed, 1 ignored |
| Scripts and content | unit tests, source layout, licence compliance, notices `--check` | 92 passed; all checks passed |
| Release | `cargo build --release --locked -p daw-ui -p daw-plugin-host` at `caeb076` | Passed. `daw-ui` 209.5 MB, about 157 MB of it recordings. Later commits change tests and docs only. |
| Project | `daw-ui --check-project Tines-73.rusty` | Valid |
| App UI | Release build, headless display | Opened the supplied project, played it, showed four pages, held an on-screen key (lit, hammer moved), switched preset, turned a knob (edited star), opened the 16-entry automation list, narrowed the window |
| Audio output | Null sink only | Not tested: nobody has listened |

With the newer local Rust 1.100, clippy fails on an existing lint in `daw-stretch/tests/golden.rs`, and seven plug-in host tests cannot find their fixture library. Neither file is touched here.

## 4. Known issues and limitations

- Some of the recorded velocity layers are quieter than the softer layer below them. A harder strike can sound up to 3.1 dB quieter (4.4 dB before the crossfade fix). I left the recordings' balance alone.
- Preset loudness differs by up to 3.9 dB. I left the preset values alone.
- Stealing a voice past 32 leaves a small step (second difference 0.018 against 0.004 for a free voice), under the new note's attack.
- A key struck immediately after the first Tines 73 is created can still wait for the disk, as can a strike after the system has evicted the pages.
- Not tried in the running app: drag and drop, racks, user presets, MIDI recording, the typing keyboard, the floating editor, reduced motion, other display scales, installation. Some have automated coverage; none of that is a hands-on check.

## 5. What remains: next priorities

- **P0, owner:** with headphones and a MIDI keyboard, play soft to hard on several keys, repeat one key with the pedal, try half pedal and dense chords on each preset. Judge the velocity dips and preset loudness. Record device, rate, buffer and dropouts.
- **P1:** decide whether to level the velocity layers or the presets if either bothers you.
- **P2:** try the items listed as not tried above on an installed build.

## 6. Git state and deliverables

- Branch `feature/tines-73-integration`. Release code at `caeb07670333aa6425959753695c41969208cf96`; this report's commit follows it.
- Committed: yes. Pushed: no. No pull request.
- Paired binaries, comparison WAV, test project and `SHA256SUMS`: `~/.cache/rusty/tines73/deliver/`. `daw-ui` SHA-256 `db14f5ce15c64cc4d67a5025699dfbfc2f138f6db92f77e1ea714d998bf2ca02`; `daw-plugin-host` `51f70e4337002e41b197735dae9766fb8ee852ccdebe15469f6e4bd55aa5366a`; WAV `9dc0de7d8529b87b59684fc2e5fca9b63fc719aa40feebc19b02f0bb160bfce2`.
- Storage after the work: 58.6 of 70 GB. My first full test run took it to 76 GB; the owner's cleanup timer and tool brought it back.
- The captures show only the instrument. No private paths or credentials were added.

## 7. Next-agent handoff

Do not build `daw-engine` with the recordings embedded in an optimised crate, and keep the `daw-tines-pcm` profile override. In a memory-limited sandbox, cap compiler jobs: a kernel out-of-memory kill takes the whole session with it. The bank ID, control order, preset order and sample notices must stay. Read the [guide](../TINES_73.md) and the [original delivery report](2026-12-26-tines-73-report.md).
