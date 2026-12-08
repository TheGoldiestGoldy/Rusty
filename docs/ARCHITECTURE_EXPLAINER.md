# Rusty — Architecture Explainer

**Edition 02 · 3 December 2026 · 49-page baseline, plus 2-page supplement dated 8 December**

[Read the current PDF](https://thegoldiestgoldy.github.io/Rusty/manual/rusty-architecture-explainer.pdf) · [Archived 49-page PDF](rusty-architecture-explainer.pdf) ·
[HTML source and build notes](explainer/README.md)

The booklet describes the architecture at `main 5f67737` (2 December 2026): the
five layers, crate boundaries, the real-time contract, the audio graph, timing,
live edits, project persistence, plug-in isolation and parameters, mixing,
recording, devices, export, testing evidence, the launch plan, a screen tour,
a glossary and contributor rules.

## Development update — 8 December 2026

**Development preview; release acceptance remains open.** Evidence baseline: merged main `b5ea582` (7 December). The numbers below are reported by the cited test runs, not a new benchmark on the release build.

| Workstream | Merged implementation and evidence | Still open |
|---|---|---|
| Direct ALSA and JACK | [#82](https://github.com/TheGoldiestGoldy/Rusty/pull/82), [#86](https://github.com/TheGoldiestGoldy/Rusty/pull/86): AIR 192\|6 stereo capture at 48 kHz/128 frames; standalone JACK recording fixture | Physical listening, timing and backend acceptance |
| Disk streaming | [#83](https://github.com/TheGoldiestGoldy/Rusty/pull/83)–[#87](https://github.com/TheGoldiestGoldy/Rusty/pull/87): 20-minute PCM parity; 30-minute take; cached peaks; bounded export; 32-track, 60-second run with no steady disk starvation | Sustained hardware stress and listening |
| Recording calibration and recovery | [#89](https://github.com/TheGoldiestGoldy/Rusty/pull/89), [#90](https://github.com/TheGoldiestGoldy/Rusty/pull/90): measured/manual per-route offset, monitor drift handling, preservation of interrupted takes | Analogue loopback, audible alignment and recovery |
| Physical routing | [#91](https://github.com/TheGoldiestGoldy/Rusty/pull/91): selectable mono inputs and stereo output pairs; five-channel fixtures | Physical interface routing and listening |
| Plug-ins | [#55](https://github.com/TheGoldiestGoldy/Rusty/pull/55), [#80](https://github.com/TheGoldiestGoldy/Rusty/pull/80): VST3 editor/processor split, transport block timing, CLAP shared memory; 941 workspace tests and 48 allocation checks at the [reported checkpoint](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/agent-reports/2026-12-07-vst3-live-host-split.md) | Production VST3 listening, dynamic latency, VST3 shared memory and soak |
| Export | [#70](https://github.com/TheGoldiestGoldy/Rusty/pull/70): Arrangement bounce/freeze, aligned stems, WAV, FLAC, optional system LAME MP3, MIDI | Listening and documented freeze/sidechain restrictions |
| Project safety | [#88](https://github.com/TheGoldiestGoldy/Rusty/pull/88): Save As protects a read-only original even through equivalent paths | Desktop acceptance |

Next: close the physical audio and plug-in acceptance gates, then complete plug-in management, native automation, tempo/meter maps, comping and warping. Device racks, sampler/drum rack, instruments and effects, Session workflows, library improvements, accessibility, packaging and release qualification follow. No date or feature-completion percentage is promised. Native PipeWire desktop integration [#81](https://github.com/TheGoldiestGoldy/Rusty/pull/81) remains open.

## What changed since Edition 01

Edition 01 described `3f9cbd8`, with PRs 12–15 still pending, six crates, about
53,000 lines and roughly 375 tests. Edition 02 is measured on `5f67737` and
adds the changes below.

| Area | Change |
|---|---|
| Timing | Arrangement notes, controllers and automation dispatch on the audio thread at exact frames (`sequencer.rs`). |
| Live edits | State-preserving graph swaps with a 256-frame crossfade; unchanged nodes keep voices and tails by `state_key`, effects by insert uid. |
| Parameters | Native effect knobs use lock-free `EffectParams` banks and glide; a knob move never recompiles. |
| Rendering | 128-frame blocks, level-based multi-core rendering, and gain/pan ramps inside blocks. |
| Session | One lane node per track, 1,024 scenes, 8,192 slots. |
| Devices | DELAY, FILTER, SATURATOR, LIMITER and BITCRUSH; drum step sequencer; per-pad swing. |
| Plug-ins | Several inserts on audio/group tracks with stable uids, parameter cards and Arrangement automation; export through enabled CLAP/VST3 inserts. |
| Mixing | Up to eight returns, pre/post sends, a master channel and built-in master effects. |
| Durability | Schema v4 with migrations, background save and rotating autosaves. |
| Interface | Settings window, master stereo meter and scope, GRID/SNAP, split time signature, TAP, CHANNEL tab, Plug-ins menu, Library left/right and non-destructive clip trim. The top-bar swing knob is gone. |
| Repository | `daw-parser` and `daw-host-client` removed; four product crates and one test-fixture workspace member. |
| Numbers | About 53k → 80,659 lines; about 375 → 668 tests; six → four product crates. |

## Evidence and scope

- Workspace: **668 passed, 0 failed, 16 ignored** (`cargo test --workspace
  --locked`, fresh run on 3 December 2026, Rust 1.97.0).
- Real-time guard: **37 passed, 0 failed** in release
  (`cargo test -p daw-engine --release --locked --test rt_no_alloc`).
- Lines: 8,815 `daw-core` + 29,857 `daw-engine` + 38,517 `daw-ui` + 3,470
  `daw-plugin-host` = **80,659** physical lines in 140 Rust files.
- Screenshots: ten fresh captures of the compiled app at `5f67737` (2× scale),
  including Settings, the step sequencer and a beat-effect card.

The booklet does not count the open layout (#59), plug-in editor (#55) or
factory preview (#60) branches as shipped. It makes no acoustic, hardware
latency, packaged-artifact or release-acceptance claim: those remain owner and
QA gates. The benchmark numbers are the named stress-harness runs documented in
`docs/AUDIO_ENGINE.md`, not a new device benchmark.

Edition 01's source and rendered PDF remain in the launch-plan reference at
`~/Projects/Rustie-launch-plan/reference/architecture-explainer-edition-01/`;
this repository keeps Edition 02's source under `docs/explainer/` so the next
edition starts from a readable HTML file rather than a PDF.

See [feature matrix](FEATURE_MATRIX.md), [known limitations](KNOWN_LIMITATIONS.md),
[audio engine](AUDIO_ENGINE.md) and [release decision](BETA1_RELEASE_DECISION.md).
