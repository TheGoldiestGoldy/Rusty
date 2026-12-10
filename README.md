<div align="center">

<img src="assets/icons/rusty-256.png" width="96" alt="Rusty app icon">

# Rusty

**A free, native music workstation for Linux, written in Rust.**<br>
OLED black, one ember accent, and every control within reach.

[![Licence: GPL-3.0-or-later](https://img.shields.io/badge/licence-GPL--3.0--or--later-ff5a1f?style=flat-square&labelColor=000)](LICENSE)
[![Platform: Linux](https://img.shields.io/badge/platform-Linux-eeebe4?style=flat-square&labelColor=000)](docs/RUSTY_DESKTOP_INSTALL.md)
[![Rust 1.97](https://img.shields.io/badge/rust-1.97-ffb01f?style=flat-square&labelColor=000)](rust-toolchain.toml)
[![CI](https://img.shields.io/github/actions/workflow/status/TheGoldiestGoldy/Rusty/ci.yml?style=flat-square&labelColor=000&label=CI)](https://github.com/TheGoldiestGoldy/Rusty/actions)
[![Status: development preview](https://img.shields.io/badge/status-development%20preview-8b8780?style=flat-square&labelColor=000)](docs/PROJECT_STATUS.md)

[**Take the interactive tour**](https://thegoldiestgoldy.github.io/Rusty/) · [**Read the manual**](https://thegoldiestgoldy.github.io/Rusty/manual/) ([PDF](https://thegoldiestgoldy.github.io/Rusty/manual/rusty-architecture-explainer.pdf)) · [Architecture explainer](docs/ARCHITECTURE_EXPLAINER.md) · [Build it](#build-and-run) · [Where it's going](#where-its-going) · [Support Rusty](#free-for-life) · [Press kit](#press-kit)

<br>

<img src="site/media/rusty-playing.gif" width="100%" alt="Rusty playing a six-track song: the playhead moves across the arrangement while meters and the output scope react">

<sub>The real app playing <i>Ember Night</i>, a song made only from Rusty's built-in instruments. Captured from the running program by <a href="scripts/showcase">a script in this repo</a>, not mocked up.</sub>

</div>

<br>

## Why Rusty exists

Making music on Linux shouldn't mean choosing between a tool that feels like a spreadsheet and one that only runs under Wine. Rusty is our answer: a DAW built for Linux from the first line, designed like a piece of hardware, and free for everyone, for good.

Its first code was written on 16 November 2026. Two weeks later it records audio, plays MIDI through its own pianos, synths and drum rack, swings a groove, ducks a pad under the kick, launches clips, automates the mix, hosts CLAP and VST3 plug-ins in separate processes, and saves everything to a readable project file. The 1 December settings PR reports 498 passing tests (five ignored); hardware acceptance remains separate. It's not finished, and we say exactly where it falls short [further down](#where-it-stands-today). But it already feels like an instrument, and that's the part we care about most.

> **Try it in your browser.** The [interactive tour](https://thegoldiestgoldy.github.io/Rusty/) has a playable drum rack built from Rusty's own factory voices, sound previews of every built-in instrument, and a clickable walk through the interface.

<br>

## Press kit

Rusty is a free digital audio workstation written in Rust for Linux. It is available as a development preview. The [release decision](docs/BETA1_RELEASE_DECISION.md) tracks the physical recording and listening checks for Beta 1.

- **Hear the workstation.** *Ember Night* is a six-track piece made with Rusty’s drum rack, synths and pianos. [Listen to the recording (MP3)](https://thegoldiestgoldy.github.io/Rusty/media/ember-night.mp3) or [watch the arrangement play (MP4)](https://thegoldiestgoldy.github.io/Rusty/media/rusty-playing.mp4).
- **Play the drum sounds.** Pick a kit, press Play and switch steps on or off to build a beat in the [browser drum sequencer](https://thegoldiestgoldy.github.io/Rusty/#play).
- **See the desktop app.** The [arrangement](site/media/arrangement.png), [mixer](site/media/mixer.png) and [drum rack](site/media/closeup-drumrack.png) screenshots were captured from Rusty. [Instrument and asset credits](THIRD_PARTY_NOTICES.md).

## A closer look

<table>
<tr>
<td width="50%"><img src="site/media/closeup-dashboard.png" alt="The top dashboard: transport keys, segmented LCD readouts and a live output scope"></td>
<td width="50%"><img src="site/media/closeup-syn1.png" alt="The SYN-1 analog poly synth panel with its OLED preset display and orange knobs"></td>
</tr>
<tr>
<td><b>The dashboard.</b> Transport keys, segmented LCD readouts for position, time, tempo and meter, and a live output scope. Hover anything and a small readout explains it.</td>
<td><b>Built-in instruments.</b> SYN-1, FM-1, EPN-1 and PNO-1 ship inside the app, each with presets, an OLED display and a playable keyboard strip.</td>
</tr>
<tr>
<td><img src="site/media/closeup-drumrack.png" alt="The drum rack: sixteen pads with LEDs"></td>
<td><img src="site/media/closeup-effects.png" alt="The effects chain with the COMP device and its gain-reduction needle"></td>
</tr>
<tr>
<td><b>Drum rack.</b> Sixteen pads with LEDs that light on every hit. Your own samples or five factory kits, with tune, decay, pan and choke per pad.</td>
<td><b>Effects that show their work.</b> EQ3, EQ8, two reverbs and a compressor whose needle reads real gain reduction. Key it from another track for sidechain ducking: here the pad breathes with the kick.</td>
</tr>
<tr>
<td><img src="site/media/closeup-automation.png" alt="Loop bracket and automation lanes in the arrangement"></td>
<td><img src="site/media/closeup-pianoroll.png" alt="The piano roll with a light keyboard, bone notes and velocity stems"></td>
</tr>
<tr>
<td><b>Loop and automation.</b> Drag the top of the ruler for a loop. Volume and pan lanes open under each track, and the engine follows every ramp.</td>
<td><b>Piano roll.</b> A light-chassis keyboard, scale highlighting and fold-to-key. Underneath: a velocity editor (draw, ramp, randomize, compress) and lanes for pitch bend, mod wheel, sustain and any CC.</td>
</tr>
<tr>
<td><img src="site/media/mixer.png" alt="The mixer with live segmented meters"></td>
<td><img src="site/media/session.png" alt="The Session grid with clip slots and scenes"></td>
</tr>
<tr>
<td><b>Mixer.</b> Segmented meters that follow the faders, with groups, mute and solo. Every meter reads real peaks.</td>
<td><b>Session grid.</b> Clip slots and scenes for jamming, quantized to the bar, alongside the arrangement.</td>
</tr>
</table>

<br>

## The thinking behind it

**One colour means "this matters".** The screen is true OLED black. Ember orange appears only where something is live: the playhead, the selected clip, a lit key, a moving meter. Your eye goes straight to the music. We call the design language *Ember/Grid*. It takes cues from hardware instruments, and every part of it is our own.

**Read it like hardware.** Numbers that matter live in segmented LCD readouts. Keys light when they're on. Devices draw their own response curves and needles. The goal is an interface you can read across the room.

**Nothing on screen is decoration.** Meters, the output scope and the compressor needle are driven by the audio engine. If something moves, sound is moving.

**The audio thread never waits.** The realtime callback owns its graph outright and talks to the rest of the app only through bounded lock-free queues and atomics. Old graphs are handed back to the UI to free, never freed mid-callback. Allocation-guard tests cover 26 render paths, from the drum rack to the sidechain, and events land on the exact sample.

**Plug-ins can't take your song down.** Each CLAP or VST3 plug-in runs in its own worker process. If one crashes, that insert falls back to the dry signal and Rusty keeps playing.

**Sound on first launch.** Pianos, synths and five drum kits are built in. No sample packs to hunt for, no licence keys, no account.

**Evidence over adjectives.** Every feature lands with tests and a dated report. Our release gates are public, including the ones still failing. You can check every claim in this README against the code.

<br>

## Development update — 9 December 2026

**Development preview; release acceptance remains open.** Evidence baseline: merged main `f4bd3b7` (9 December). The numbers below are reported by the cited test runs, not a new benchmark on the release build.

| Workstream | Merged implementation and evidence | Still open |
|---|---|---|
| Direct ALSA and JACK | [#82](https://github.com/TheGoldiestGoldy/Rusty/pull/82), [#86](https://github.com/TheGoldiestGoldy/Rusty/pull/86): AIR 192\|6 stereo capture at 48 kHz/128 frames; standalone JACK recording fixture | Physical listening, timing and backend acceptance |
| Disk streaming | [#83](https://github.com/TheGoldiestGoldy/Rusty/pull/83)–[#87](https://github.com/TheGoldiestGoldy/Rusty/pull/87): 20-minute PCM parity; 30-minute take; cached peaks; bounded export; 32-track, 60-second run with no steady disk starvation | Sustained hardware stress and listening |
| Recording calibration and recovery | [#89](https://github.com/TheGoldiestGoldy/Rusty/pull/89), [#90](https://github.com/TheGoldiestGoldy/Rusty/pull/90): measured/manual per-route offset, monitor drift handling, preservation of interrupted takes | Analogue loopback, audible alignment and recovery |
| Physical routing | [#91](https://github.com/TheGoldiestGoldy/Rusty/pull/91): selectable mono inputs and stereo output pairs; five-channel fixtures | Physical interface routing and listening |
| Plug-ins | [#55](https://github.com/TheGoldiestGoldy/Rusty/pull/55), [#80](https://github.com/TheGoldiestGoldy/Rusty/pull/80): VST3 editor/processor split, transport block timing, CLAP shared memory; 941 workspace tests and 48 allocation checks at the [reported checkpoint](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/agent-reports/2026-12-07-vst3-live-host-split.md) | Physical listening and low-buffer qualification remain open; [#94](https://github.com/TheGoldiestGoldy/Rusty/pull/94)–[#96](https://github.com/TheGoldiestGoldy/Rusty/pull/96) merge dynamic latency, VST3 shared memory and reduced bridge padding |
| Export | [#70](https://github.com/TheGoldiestGoldy/Rusty/pull/70): Arrangement bounce/freeze, aligned stems, WAV, FLAC, optional system LAME MP3, MIDI | Listening and documented freeze/sidechain restrictions |
| Project safety | [#88](https://github.com/TheGoldiestGoldy/Rusty/pull/88): Save As protects a read-only original even through equivalent paths | Desktop acceptance |

9 December checkpoint: separate 16-worker, ten-minute CLAP and VST3 runs at 48 kHz / 256 frames reported zero plug-in misses, with one and two render-period overruns respectively. A 128-frame CLAP run missed after 10.75 seconds. Native parameter automation [#98](https://github.com/TheGoldiestGoldy/Rusty/pull/98) is a draft. Press kit link merged in #97.

Next: close the physical audio and plug-in acceptance gates, then complete plug-in management, native automation, tempo/meter maps, comping and warping. Device racks, sampler/drum rack, instruments and effects, Session workflows, library improvements, accessibility, packaging and release qualification follow. No date or feature-completion percentage is promised. Native PipeWire desktop integration [#81](https://github.com/TheGoldiestGoldy/Rusty/pull/81) remains open.

## Development progress

| Date | Milestone |
|---|---|
| 16 Nov | Musical time model and a native audio engine, with realtime allocation guards from day one |
| 17 Nov | Arrangement, piano roll, Library, Session grid, group routing and a mixer |
| 19 Nov | MIDI keyboard audition, native EQ and reverbs, metronome, audio recording |
| 20 Nov | CLAP and VST3 effects and instruments in an isolated worker process |
| 21 Nov | First integrated build: saved Session scenes, batch editing, SoundFonts. 154 tests passed, and a ten-minute recording ran with zero dropped input |
| 22 Nov | A real mic session found quiet takes and weak feedback. Input meters, channel choice and click-to-seek followed |
| **29 Nov** | **Ember/Grid redesign**, loop bracket, automation lanes, compressor, drag-and-drop editing and a GPL-3.0 licence. Then built-in PNO-1, EPN-1, SYN-1 and FM-1, the drum rack and sampler, groove and swing, sidechain, MIDI controller lanes, a velocity editor, MIDI file import and export, and hover help |
| 30 Nov | Open factory sound library work, a Wayland launch fix, and a maturity plan built from an outside-style audit |
| **1 Dec** | **Engine 2.0 lands.** Tracks as engine nodes, block rendering across several cores (bit-identical to one core), edits while playing without stopping, sequencing on the audio thread, exports that match playback sample for sample, loop crossfades, sidechain latency compensation and on-time live MIDI. Also project versions with migrations and background saves, xrun and device-loss handling, several plug-ins per track, non-destructive clip trim, a Settings window, a grid selector and split time signature, per-pad swing, channel copy and paste, and a stereo master meter with a real scope |

| **1 Dec** | **Engine maturity and workflow:** block-based multi-core rendering, live graph swaps, engine-owned sequencing, shared offline export, background saving, shared undo snapshots, device recovery, multiple live inserts, MIDI timing improvements, clip trimming, channel clipboard, per-pad swing, master metering and Settings. |

The full record, with every report and screenshot, is in the [development story](docs/DEVELOPMENT_STORY.md) and [agent reports](docs/agent-reports/README.md).

<br>

## Where it's going

We want Rusty to become the DAW people reach for first, on Linux and then everywhere. Not by copying the big names feature for feature, but by being the one that feels best to play, never gets in the way, and never asks for money to unlock your own music.

1. **Beta 1: make and save a song.** Record, edit, mix, save, reopen and export on real hardware. Physical recording-to-export, hardware listening, reliability and packaging acceptance remain. ([release decision](docs/BETA1_RELEASE_DECISION.md))
2. **Beta 2: make it dependable.** Device recovery, measured latency, long sessions, clean installs on more than one distribution.
3. **Engine 2.0: scale to real sessions.** Core milestones are merged: track-based graph nodes, block processing, multi-core rendering, engine-owned Arrangement sequencing and shared offline rendering. Session capacity, live block ramps and disk streaming have landed. Native PipeWire desktop integration and physical-device qualification remain.
4. **v1: a production tool.** Plug-in editor windows and parameter automation, sends and returns, time-stretching, MIDI and stem interchange, automation in exports.
5. **Beyond.** More instruments, macOS and Windows builds, and [Autonatural](docs/AUTONATURAL.md), our research into pitch correction that keeps a singer's expression.

[Full roadmap](docs/ROADMAP.md)

<br>

## Free for life

Rusty has no price, no tiers and no subscription, and it never will. The licence, **GPL-3.0-or-later**, guarantees that the code stays open: anyone can read it, change it and share it, and nobody can lock it away.

<br>

Development is funded by people who choose to support it. Donations pay for development time, test hardware and, one day, a small team. Contributions of code, sounds, testing and honest feedback matter just as much.
- **Sponsor:** _GitHub Sponsors link coming soon_
- **One-off tip:** https://ko-fi.com/rustydaw
- **Contribute:** read the [contributing guide](CONTRIBUTING.md), then pick an issue or open one
- **Spread the word:** a star helps more people find Rusty

<br>

## Where it stands today

Rusty is a **development preview**. Here is what it can't do yet, so nobody is surprised:

- **Mid-size sessions.** Up to 128 tracks and 4,096 Arrangement clips; Session has 1,024 scenes and 8,192 slots. The engine renders blocks across real-time workers when scheduling permits, falling back to one core otherwise. Session playback and recording edits can still restart playback.
- **Plug-in support is partial.** Live CLAP/VST3 instruments and effects, including multiple inserts on audio tracks and groups, are implemented for limited tested combinations. Editor and parameter infrastructure is merged for tested combinations; dynamic latency and VST3 shared memory are merged; production listening and low-buffer qualification remain open.
- **Export compatibility is still being qualified.** Arrangement bounce, freeze, flatten and stem export are merged, with WAV, FLAC, optional system LAME MP3 and MIDI. Freeze is Arrangement-only; some external sidechain and post-fader combinations are restricted. Named fixtures do not establish broad compatibility or heard-audio parity.
- Linux only for now. Beta 1 is waiting on hardware listening tests. ([status](docs/PROJECT_STATUS.md) · [known limitations](docs/KNOWN_LIMITATIONS.md))

<br>

## Build and run

On a recent Ubuntu, Debian, Fedora or Arch system, one script installs the build packages and Rust, builds Rusty and adds it to your app menu:

```bash
git clone https://github.com/TheGoldiestGoldy/Rusty.git
cd Rusty
./scripts/bootstrap-rusty.sh
```

Or build it yourself. You need Rust 1.89 or newer, a C toolchain, `pkg-config`, and the ALSA, JACK, PulseAudio, X11/Wayland and OpenGL development packages ([full list](docs/DEVELOPMENT.md)).

```bash
cargo build --locked --release -p daw-ui -p daw-plugin-host
./target/release/daw-ui
```

Then press <kbd>Space</kbd>. The starter song plays through the built-in synth. [First session guide](docs/GETTING_STARTED.md) · [Desktop install](docs/RUSTY_DESKTOP_INSTALL.md)

<details>
<summary><b>Run the checks</b></summary>

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

</details>

<br>

## Architecture explainer

[**Read the illustrated architecture guide**](docs/ARCHITECTURE_EXPLAINER.md) · [Open the current PDF](https://thegoldiestgoldy.github.io/Rusty/manual/rusty-architecture-explainer.pdf) · [Archived Edition 02 PDF](docs/rusty-architecture-explainer.pdf)

Edition 02 explains the audio graph, real-time contract, multi-core renderer, plug-in isolation, recording, instruments and Ember/Grid interface. The original Edition 02 is a dated 3 December snapshot of `5f67737`; the December 8 development supplement records later merged work separately. The companion page records subsequent merged work and remaining release gates.

<br>

## Under the hood

| Crate | What it does |
|---|---|
| [`daw-core`](crates/daw-core) | Musical time, the project model, scales, commands and undo |
| [`daw-engine`](crates/daw-engine) | Render graph, audio and MIDI scheduling, native devices and DSP |
| [`daw-ui`](crates/daw-ui) | The egui application: editors, mixer, Library, recording and project files |
| [`daw-plugin-host`](crates/daw-plugin-host) | Isolated CLAP and VST3 scanning, offline rendering and the realtime plug-in worker |

[Architecture](docs/ARCHITECTURE.md) · [Audio engine](docs/AUDIO_ENGINE.md) · [Project format](docs/PROJECT_FORMAT.md) · [Documentation index](docs/README.md)

**How we build it.** Rusty is developed with AI coding agents working in small, reviewed steps, with a person making every musical decision and doing the listening. Every change keeps its tests, its report and its evidence in this repository, so you can see exactly how each part came to be.

<br>

## Credits and licence

Rusty is free software under the [GNU General Public License v3.0 or later](LICENSE).

For every binary release, the corresponding source is the repository tree at the same release tag on [TheGoldiestGoldy/Rusty](https://github.com/TheGoldiestGoldy/Rusty/tags). Release archives must keep `LICENSE`, `THIRD_PARTY_NOTICES.md` and `THIRD_PARTY_LICENSES.txt` beside the binaries.

PNO-1, EPN-1, SYN-1 and FM-1 are Rust ports of the MIT-licensed mda Piano, ePiano, JX10 and DX10 by **Paul Kellett**, via **Matthijs Hollemans**' JUCE edition. The factory drum kits are original synthesis. Interface fonts are Archivo and IBM Plex Mono under the SIL Open Font License. Every dependency is listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md)

<div align="center"><br><sub>Made on Linux, in Rust, in the open.</sub></div>
