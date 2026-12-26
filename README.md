<div align="center">

<img src="assets/icons/rusty-256.png" width="96" alt="Rusty app icon">

# Rusty

**A free, native music workstation for Linux, written in Rust.**<br>
True black, ember orange for what is live, lamp-red keys you can see are pressable, a cobalt accent, and every control within reach.

[![Licence: GPL-3.0-or-later](https://img.shields.io/badge/licence-GPL--3.0--or--later-ff5a1f?style=flat-square&labelColor=000)](LICENSE)
[![Platform: Linux](https://img.shields.io/badge/platform-Linux-eeebe4?style=flat-square&labelColor=000)](docs/RUSTY_DESKTOP_INSTALL.md)
[![Rust 1.97](https://img.shields.io/badge/rust-1.97-ffb01f?style=flat-square&labelColor=000)](rust-toolchain.toml)
[![CI](https://img.shields.io/github/actions/workflow/status/TheGoldiestGoldy/Rusty/ci.yml?style=flat-square&labelColor=000&label=CI)](https://github.com/TheGoldiestGoldy/Rusty/actions)
[![Status: development preview](https://img.shields.io/badge/status-development%20preview-8b8780?style=flat-square&labelColor=000)](docs/PROJECT_STATUS.md)

[**Take the interactive tour**](https://thegoldiestgoldy.github.io/Rusty/) · [**Read the manual**](https://thegoldiestgoldy.github.io/Rusty/manual/) ([PDF](https://thegoldiestgoldy.github.io/Rusty/manual/rusty-architecture-explainer.pdf)) · [Architecture explainer](docs/ARCHITECTURE_EXPLAINER.md) · [Build it](#build-and-run) · [Where it's going](#where-its-going) · [Support Rusty](#free-for-life) · [**Support on Ko-fi**](https://ko-fi.com/rustydaw) · [Press kit](#press-kit)

[**Launch Queue progress: 162 briefs**](docs/launch-progress/README.md)

<br>

<a href="https://thegoldiestgoldy.github.io/Rusty/"><img src="site/media/afterburn-film.jpg" width="100%" alt="Watch the one-minute Rusty film"></a>

<sub><a href="https://thegoldiestgoldy.github.io/Rusty/">Watch the film</a> · <a href="https://thegoldiestgoldy.github.io/Rusty/#listen">Explore the eight tracks behind <i>Afterburn</i></a></sub>

</div>

<br>

## Why Rusty exists

Making music on Linux shouldn't mean choosing between a tool that feels like a spreadsheet and one that only runs under Wine. Rusty is our answer: a DAW built for Linux from the first line, designed like a piece of hardware, and free for everyone, for good.

Rusty began on 16 November 2026 with a native audio engine and a musical time model. Today you can record takes, build a song in Arrangement or Session, play built-in instruments, automate a mix, host supported CLAP, VST3 and LV2 plug-ins, and save, reopen and export your work. The [development update](#development-update--12-december-2026) covers the latest additions and the [release decision](docs/BETA1_RELEASE_DECISION.md) tracks Beta 1 acceptance.

> **Try it in your browser.** The [interactive tour](https://thegoldiestgoldy.github.io/Rusty/) has a playable drum rack built from Rusty's own factory voices, sound previews of every built-in instrument, and a clickable walk through the interface.

<br>

## Press kit

Rusty is a free digital audio workstation written in Rust for Linux. It is available as a development preview. The [release decision](docs/BETA1_RELEASE_DECISION.md) tracks the physical recording and listening checks for Beta 1.

- **Hear the workstation.** [Watch *Afterburn* play in Rusty](https://thegoldiestgoldy.github.io/Rusty/#listen), [listen to the film soundtrack](https://thegoldiestgoldy.github.io/Rusty/media/afterburn.m4a) or [download the eight-track project](https://thegoldiestgoldy.github.io/Rusty/media/afterburn.zip). Unzip the folder and open `Afterburn.rusty` in the Linux development preview.
- **Play the drum sounds.** Pick a kit, press Play and switch steps on or off to build a beat in the [browser drum sequencer](https://thegoldiestgoldy.github.io/Rusty/#play).
- **Test a Linux audio trade-off.** On an AIR 192|6 at 44.1 kHz with 32 frames selected, raising the output request to 256 frames brought the first 100 ms of playback from zero exact matches in six starts to six in six. Median time from pressing Play to signal on the PulseAudio stream monitor rose from 16.95 to 22.27 ms. [Repeat the test on another interface](https://github.com/TheGoldiestGoldy/Rusty/pull/202). The measurement ends at the stream monitor. Physical output latency remains unmeasured.
- **See the desktop app.** The [arrangement](site/media/arrangement.png), [mixer](site/media/mixer.png) and [drum rack](site/media/closeup-drumrack.png) screenshots were captured from Rusty. [Instrument and asset credits](THIRD_PARTY_NOTICES.md).

## A closer look

<table>
<tr>
<td width="50%"><img src="site/media/closeup-dashboard.png" alt="The top dashboard: transport keys, segmented LCD readouts and a live output scope"></td>
<td width="50%"><img src="site/media/closeup-syn1.png" alt="The SYN-1 analog poly synth panel with its dot-matrix preset display and cobalt, amber, bone and ember knobs"></td>
</tr>
<tr>
<td><b>The dashboard.</b> The dot-matrix RUSTY. logo, transport keys, segmented LCD readouts for position, time, tempo and meter, and a live output scope. Hover anything and a small readout explains it.</td>
<td><b>Built-in instruments.</b> Rusty Tines 73, SYN-1, FM-1, EPN-1 and PNO-1 ship inside the app with factory presets and playable keyboards.</td>
</tr>
<tr>
<td><img src="site/media/closeup-drumrack.png" alt="The drum rack: sixteen pads with LEDs"></td>
<td><img src="site/media/closeup-effects.png" alt="The effects chain with the COMP device and its gain-reduction needle"></td>
</tr>
<tr>
<td><b>Drum rack.</b> Sixteen pads with LEDs that light on every hit. Your own samples, nine synthesized kits or two recorded ones, with tune, decay, pan and choke per pad.</td>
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
<td><b>Mixer.</b> Hardware-style faders with segmented meters beside them, a pan knob on every strip, groups, mute and solo. Every meter reads real peaks.</td>
<td><b>Session grid.</b> Clip slots and scenes for jamming, quantized to the bar, alongside the arrangement.</td>
</tr>
</table>

<br>

## The thinking behind it

**Colour means something.** The screen is true OLED black with no grey panels. Text is bone white. Every key you can press is a bold lamp-red box, so you can see what is clickable without hunting. Ember orange appears where something is live: the playhead, the selected clip, a lit key, a moving meter. Cobalt blue is where your pointer is. Knobs and fader wheels replace sliders. Your eye goes straight to the music. We call the design language *Ember/Grid*. It takes cues from hardware instruments, and every part of it is our own.

**Read it like hardware.** Numbers that matter live in segmented LCD readouts. Keys light when they're on. Devices draw their own response curves and needles. The goal is an interface you can read across the room.

**Nothing on screen is decoration.** Meters, the output scope and the compressor needle are driven by the audio engine. If something moves, sound is moving.

**The audio thread never waits.** The realtime callback owns its graph outright and talks to the rest of the app only through bounded lock-free queues and atomics. Old graphs are handed back to the UI to free, never freed mid-callback. Allocation-guard tests cover 26 render paths, from the drum rack to the sidechain, and events land on the exact sample.

**Plug-ins can't take your song down.** Each CLAP or VST3 plug-in runs in its own worker process. If one crashes, that insert falls back to the dry signal and Rusty keeps playing.

**Sound on first launch.** Pianos, synths and five drum kits are built in. No sample packs to hunt for, no licence keys, no account.

**Evidence over adjectives.** Every feature lands with tests and a dated report. Our release gates are public, including the ones still failing. You can check every claim in this README against the code.

<br>

## Development update — 12 December 2026

Rusty is a **Linux development preview**. These changes are on `main`.

| Workflow | What you can do | Work on GitHub |
|---|---|---|
| Record and edit | Record a separate take on each loop pass, drag across your best sections to combine them, and keep the originals. Add markers, adjust crossfades, insert or delete time across tracks, and consolidate audio or MIDI clips. Set tempo ramps and time signatures from the timeline. | [Loop takes](https://github.com/TheGoldiestGoldy/Rusty/pull/112) · [Arrangement](https://github.com/TheGoldiestGoldy/Rusty/pull/107) · [Tempo and meter](https://github.com/TheGoldiestGoldy/Rusty/pull/104) |
| Play in Session | Record audio and MIDI into slots, overdub MIDI, edit clip envelopes, and set how clips and scenes launch and what plays next. | [Launching](https://github.com/TheGoldiestGoldy/Rusty/pull/120) · [Slot recording](https://github.com/TheGoldiestGoldy/Rusty/pull/127) · [Clip envelopes](https://github.com/TheGoldiestGoldy/Rusty/pull/130) |
| Shape sound and automate | Draw automation or record knob and fader moves. Map a hardware controller with MIDI Learn or send live MIDI to external gear. Use seven MIDI effects, device presets and A/B comparison, mixer utility and metering, chorus, reverbs, a spectrum display and a tuner. | [Automation](https://github.com/TheGoldiestGoldy/Rusty/pull/111) · [MIDI Learn](https://github.com/TheGoldiestGoldy/Rusty/pull/109) · [Presets](https://github.com/TheGoldiestGoldy/Rusty/pull/118) · [Mixer](https://github.com/TheGoldiestGoldy/Rusty/pull/114) · [Spatial effects](https://github.com/TheGoldiestGoldy/Rusty/pull/129) |
| Work with plug-ins | Scan and manage supported CLAP and VST3 plug-ins, route sidechains into compatible effects, and use supported LV2 effects and instruments with saved state and offline export. LV2 uses Rusty’s parameter card. | [Plug-in Manager](https://github.com/TheGoldiestGoldy/Rusty/pull/100) · [Sidechains](https://github.com/TheGoldiestGoldy/Rusty/pull/110) · [LV2](https://github.com/TheGoldiestGoldy/Rusty/pull/124) |
| Save, recover and share | Collect project audio, relink missing files, restore a newer backup, start from a template and jump through labelled undo history. Bounce or freeze Arrangement tracks, export aligned stems, and mix down to WAV, FLAC or optional MP3. MIDI export is also available. | [Media](https://github.com/TheGoldiestGoldy/Rusty/pull/113) · [Recovery](https://github.com/TheGoldiestGoldy/Rusty/pull/125) · [Export](https://github.com/TheGoldiestGoldy/Rusty/pull/70) |
| Record longer sessions | Stream long audio from disk, set a media memory budget, choose physical ALSA/JACK channels, calibrate recording timing and preserve an interrupted take. A 30-minute recording fixture and a 20-minute export comparison exercised the streaming paths. | [Long takes](https://github.com/TheGoldiestGoldy/Rusty/pull/84) · [Streaming export](https://github.com/TheGoldiestGoldy/Rusty/pull/87) · [Recovery](https://github.com/TheGoldiestGoldy/Rusty/pull/90) · [Routing](https://github.com/TheGoldiestGoldy/Rusty/pull/91) |

The desktop Library and menus share a consistent layout and controls. The browser drum sequencer now has step editing with undo, per-pad controls and two recorded kits. [Desktop design](https://github.com/TheGoldiestGoldy/Rusty/pull/123) · [Drum sequencer](https://github.com/TheGoldiestGoldy/Rusty/pull/131) · [Recorded kits](https://github.com/TheGoldiestGoldy/Rusty/pull/133)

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
| 2–9 Dec | Plug-in editors and automation, sends and returns, factory previews, piano-roll tools, disk streaming, physical audio routing and recovery, plug-in timing, MIDI effects, and bounce/freeze/stems. |
| 10–12 Dec | Tempo and meter maps, loop takes, Arrangement editing, Session recording, controller mapping, LV2, presets, recovery and portable projects. |

The full record, with every report and screenshot, is in the [development story](docs/DEVELOPMENT_STORY.md) and [agent reports](docs/agent-reports/README.md).

<br>

## Where it's going

1. **Audio stretch and pitch.** The processing foundation has merged. Engine integration is in review, with saved clip settings and editing controls still ahead. [Active work](https://github.com/TheGoldiestGoldy/Rusty/pull/134)
2. **Capture a Session performance into Arrangement.** The open change records launches, stops and mixer moves. Review found playback differences when capture starts during a clip or crossfade, and those cases need to match before merge. [Active work](https://github.com/TheGoldiestGoldy/Rusty/pull/132)
3. **Native PipeWire.** An opt-in stereo backend with fallback is in an open change. [Active work](https://github.com/TheGoldiestGoldy/Rusty/pull/81)
4. **Beta 1 and beyond.** Verify physical recording through export, headphone listening, latency, recovery and packaging. Later roadmap work includes device racks, expanded sampler and drum workflows, MIDI clock, Library search and accessibility. Beta 2 adds long-session and cross-distribution testing. [Roadmap](docs/ROADMAP.md) · [Beta 1 decision](docs/BETA1_RELEASE_DECISION.md)

<br>

## Free for life

Rusty has no price, no tiers and no subscription, and it never will. The licence, **GPL-3.0-or-later**, guarantees that the code stays open: anyone can read it, change it and share it, and nobody can lock it away.

<br>

Development is funded by people who choose to support it. Donations pay for development time, test hardware and, one day, a small team. Contributions of code, sounds, testing and honest feedback matter just as much.
- **Sponsor:** [GitHub Sponsors](https://github.com/sponsors/TheGoldiestGoldy)
- **One-off tip:** [Support Rusty on Ko-fi](https://ko-fi.com/rustydaw)
- **Contribute:** read the [contributing guide](CONTRIBUTING.md), then pick an issue or open one
- **Spread the word:** a star helps more people find Rusty

<br>

## Where it stands today

Rusty is a **development preview**. These are the current compatibility and release limits.

- **Mid-size sessions.** Up to 128 tracks and 4,096 Arrangement clips; Session has 1,024 scenes and 8,192 slots. The engine renders blocks across real-time workers when scheduling permits, falling back to one core otherwise. Session playback and recording edits can still restart playback.
- **Plug-in compatibility.** CLAP and VST3 editor windows and parameter controls work with tested combinations. Supported LV2 plug-ins use the generic parameter card. Production listening and low-buffer qualification remain open.
- **Export compatibility is still being qualified.** Arrangement bounce, freeze, flatten and stem export are merged, with WAV, FLAC, optional system LAME MP3 and MIDI. Freeze is Arrangement-only; some external sidechain and post-fader combinations are restricted. Named fixtures do not establish broad compatibility or heard-audio parity.
- **Linux preview.** Beta 1 still requires physical recording, listening, reliability and packaging acceptance. [Release decision](docs/BETA1_RELEASE_DECISION.md) · [Known limitations](docs/KNOWN_LIMITATIONS.md)

<br>

## Build and run

On Debian or Ubuntu, or on an Arch-based system, the bootstrap script installs the build dependencies and Rust, builds Rusty, and adds it to your app menu. It uses `apt-get` or `pacman`:

```bash
git clone https://github.com/TheGoldiestGoldy/Rusty.git
cd Rusty
./scripts/bootstrap-rusty.sh
```

To build manually, including on other distributions, install the equivalent development packages. You need Rust 1.89 or newer, a C toolchain, `pkg-config`, and the ALSA, JACK, PulseAudio, X11/Wayland and OpenGL development packages ([full list](docs/DEVELOPMENT.md)).

```bash
cargo build --locked --release -p daw-ui -p daw-plugin-host
./target/release/daw-ui
```

Rusty opens an empty project unless you’ve chosen a default template. To hear the built-in starter song, choose **File → open demo song**, then press <kbd>Space</kbd>. From the repository directory, you can also launch it with `./target/release/daw-ui --demo`.

*Afterburn* is a separate downloadable project. Unzip it and open `Afterburn.rusty` in Rusty. [First session guide](docs/GETTING_STARTED.md) · [Desktop install](docs/RUSTY_DESKTOP_INSTALL.md)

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

[Rusty Tines 73](docs/TINES_73.md) uses [jRhodes3d](https://github.com/sfzinstruments/jlearman.jRhodes3d) stereo samples by **Jeffrey Learman**, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The build converts the FLAC files to PCM without loss. Rusty adapts the CC0 key and velocity mapping and adds effects.

PNO-1, EPN-1, SYN-1 and FM-1 are Rust ports of the MIT-licensed mda Piano, ePiano, JX10 and DX10 by **Paul Kellett**, via **Matthijs Hollemans**' JUCE edition. The factory drum kits are original synthesis. Interface fonts are Familjen Grotesk, Doto and Red Hat Mono under the SIL Open Font License. Every dependency is listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md)

<div align="center"><br><sub>Made on Linux, in Rust, in the open.</sub></div>
