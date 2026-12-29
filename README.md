<div align="center">

<img src="assets/icons/rusty-256.png" width="96" alt="Rusty app icon">

# Rusty

**A free, open-source DAW for Linux, with effects that show you what their knobs do.**<br>
Write a beat, play a synth, record a take, launch clips, mix it and master it. Native, written in Rust, no account.

[![Licence: GPL-3.0-or-later](https://img.shields.io/badge/licence-GPL--3.0--or--later-ff5a1f?style=flat-square&labelColor=000)](LICENSE)
[![Platform: Linux](https://img.shields.io/badge/platform-Linux-eeebe4?style=flat-square&labelColor=000)](docs/RUSTY_DESKTOP_INSTALL.md)
[![Rust 1.89 or newer](https://img.shields.io/badge/rust-1.89%2B-ffb01f?style=flat-square&labelColor=000)](Cargo.toml)
[![CI](https://img.shields.io/github/actions/workflow/status/TheGoldiestGoldy/Rusty/ci.yml?style=flat-square&labelColor=000&label=CI)](https://github.com/TheGoldiestGoldy/Rusty/actions)
[![Status: development preview](https://img.shields.io/badge/status-development%20preview-8b8780?style=flat-square&labelColor=000)](docs/PROJECT_STATUS.md)

[**Play with it in your browser**](https://thegoldiestgoldy.github.io/Rusty/) · [**Read the manual**](https://thegoldiestgoldy.github.io/Rusty/manual/) · [**Manual PDF**](https://thegoldiestgoldy.github.io/Rusty/manual/rusty-manual.pdf) · [**Build it**](#build-and-run) · [What's new](#new-this-december) · [What's not ready](#where-it-stands-today) · [Support Rusty](#free-for-life) · [Press kit](#press-kit)

[**Launch Queue progress: 162 briefs**](docs/launch-progress/README.md)

<br>

<a href="https://thegoldiestgoldy.github.io/Rusty/"><img src="site/media/afterburn-film.jpg" width="100%" alt="Watch the one-minute Rusty film"></a>

<sub><a href="https://thegoldiestgoldy.github.io/Rusty/">Watch the film</a> · <a href="https://thegoldiestgoldy.github.io/Rusty/#listen">Hear the eight tracks behind <i>Afterburn</i></a></sub>

</div>

<br>

## Six effects have a face

<a href="https://thegoldiestgoldy.github.io/Rusty/#effects"><img src="site/media/faces.gif" width="100%" alt="Six Rusty effects moving as their knobs turn: three lifts, a press on a spring, a ball under a bar, a blocky blue creature, twins on a seesaw and a choir"></a>

A compressor is a press on a spring. A limiter is a bar nobody gets past. Take bits away from the bitcrusher and its creature turns into blocks. Panning tips a seesaw, and the chorus is a choir with one singer for each voice.

They're cute, and they're also the readout. Each part of a picture shows one setting and has the colour of its knob, so you can see what a sound is doing before you know the word for it. The animation above was captured frame by frame from the app.

**[Turn the knobs yourself.](https://thegoldiestgoldy.github.io/Rusty/#effects)** The website runs the same six effects on a beat, a piano, a synth or a whole song. A [test](scripts/test-site-fx.mjs) compares the website's versions with the app's own engine at a fixed set of settings.

<br>

## Rusty JUNE-6

Pick [JUNE-6](docs/JUNE_6.md) in the synth library. Try **Velvet Dusk**, hold a chord and switch the stereo chorus between off, I and II. The six voices, eight original patches and full panel work without a plug-in or a sample download.

## What you can make with it

<table>
<tr>
<td colspan="2"><a href="site/media/app/arrangement.webp"><img src="site/media/app/arrangement-half.webp" width="100%" alt="Afterburn playing in Rusty: eight colourful tracks in the arrangement with the mixer underneath"></a></td>
</tr>
<tr>
<td colspan="2"><b>A whole song.</b> Tracks, waveforms, markers and automation on top, any editor you like underneath. Tempo ramps and time signatures live on the timeline. Edit while it plays, and Rusty swaps your change in without stopping.</td>
</tr>
<tr>
<td width="50%"><a href="site/media/app/beats.webp"><img src="site/media/app/beats-half.webp" width="100%" alt="The drum sequencer playing a pattern on Big Rusty Drums"></a></td>
<td width="50%"><a href="site/media/app/notes.webp"><img src="site/media/app/notes-half.webp" width="100%" alt="The piano roll with a scale highlighted and velocities underneath"></a></td>
</tr>
<tr>
<td><b>Beats.</b> Eleven kits, two of them recordings of real drums. Swap the kit while the beat loops and your steps stay. Kits load already mixed, and your own samples work on any pad.</td>
<td><b>Melodies.</b> Play a piano, a synth or the recorded electric piano in Rusty Tines 73. Highlight a scale, fold to it, stamp chords, and drag notes from either end. Velocity, pitch bend and controllers sit underneath. Seven MIDI effects go before the instrument.</td>
</tr>
<tr>
<td><a href="site/media/app/session.webp"><img src="site/media/app/session-half.webp" width="100%" alt="The Session grid playing a scene"></a></td>
<td><a href="site/media/app/mixer.webp"><img src="site/media/app/mixer-half.webp" width="100%" alt="The mixer with segmented meters beside each fader"></a></td>
</tr>
<tr>
<td><b>Jams.</b> Launch clips and scenes on the bar, then record the performance into the Arrangement and edit it like any other song.</td>
<td><b>Mixes.</b> Groups, sends, sidechains from any track, and loudness on the master. Every meter reads the audio engine: if it moves, sound is moving.</td>
</tr>
<tr>
<td colspan="2"><a href="site/media/app/master.webp"><img src="site/media/app/master-half.webp" width="100%" alt="The master chain open, with pictures for UTILITY, COMP and LIMITER"></a></td>
</tr>
<tr>
<td colspan="2"><b>Masters.</b> Drag a chain such as Clean Finish, Punch or Warm Finish onto the master. Open any device in it, compare before and after, and match the loudness so louder can't fool you.</td>
</tr>
</table>

**In the box:** a piano, an electric piano, an analogue-style synth, an FM synth, [JUNE-6](docs/JUNE_6.md) and [LDR-3](docs/LDR_3.md), a drum rack, two samplers, 24 effects and seven MIDI effects. Rusty also plays SoundFonts, and hosts CLAP, VST3 and LV2 plug-ins, each in its own process.

**In and out:** record audio over a loop and combine the best takes. Map a hardware controller, sync to a MIDI clock, or play external gear. Export WAV, FLAC, stems, MIDI, or MP3 when LAME is installed.

<br>

## New this December

Everything here landed on `main` in December 2026.

| | |
|---|---|
| **Devices** | EQ3, COMP, LIMITER, BITCRUSH, UTILITY and CHORUS have pictures. Instruments, effects and plug-ins sit in one row of equal boxes that grow with the panel. **swap** replaces one in place, and its X or the Delete key removes it. |
| **Beats** | The kit menu is in the drum sequencer, with 4 to 16 drums in view and two recorded kits in lossless quality. |
| **Notes** | Resize notes from both ends, several at a time. Double-click to add one. Alt+scroll makes the rows taller. |
| **Stretch** | Fit an audio clip to the song with Tonal, Texture or Beats, and move its hits with warp markers. |
| **Mastering** | Seven chains for the master and three for a bus, all made of devices you can open and change. |
| **Recording** | Hear yourself with **MON**, only when you ask to. A new track takes the next free input. If an interface disappears, Rusty says what it kept. |
| **Library** | Your folders are indexed. Search by name, tempo and key, keep favourites, and sort sounds into six colours. **REAL** lists the recorded instruments that passed Rusty's catalogue check, once you've [built their sound packs](tools/content/rusty_content.py). Files from the desktop land where you drop them. |
| **Safety** | **Recover Session** shows what survived a crash. A shared project can't start a plug-in you haven't allowed, and an optional setting limits what plug-ins can read. |
| **Flow** | Loading audio, starting plug-ins and choosing files no longer freeze the window. |

Every change, with its date, is in the [changelog](CHANGELOG.md).

<br>

## The thinking behind it

**Colour means something.** The screen is true black. Text is bone white, every key you can press is a lamp-red box, ember orange marks what is live, and cobalt blue is where your pointer is. We call it *Ember/Grid*. It takes cues from hardware instruments, and every part of it is our own.

**Nothing moves for show.** The meters and the output scope are driven by the audio engine, and the effect pictures by their settings.

**The audio thread never waits.** The callback owns its graph and talks to the rest of the app through bounded lock-free queues. Tests run real graphs, from the drum rack to the sidechain, and one stray memory allocation fails the build.

**A plug-in can't take your song down.** Each one runs in its own process. If it crashes, that insert falls back to the dry signal and Rusty keeps playing.

**You can check all of this.** Features land with tests and a dated report, and the [release gates](docs/BETA1_RELEASE_DECISION.md) are public, including the ones that aren't met.

<br>

## Where it stands today

Rusty is a **development preview**. You can record, edit, mix, save and export songs with it now. Keep copies of the ones you care about.

- **Hardware and ears.** Beta 1 waits for physical recording, headphone listening, latency and long sessions to be accepted on real devices. [Release decision](docs/BETA1_RELEASE_DECISION.md)
- **Plug-ins.** CLAP, VST3 and LV2 work in tested combinations. LV2 plug-ins use Rusty's own parameter card, and very small audio buffers need more testing.
- **Stretch.** It works on Arrangement clips, and Beats needs a clip that fits in memory. Session clips, reversed clips and repitched clips don't use it yet.
- **Editing while it plays.** Arrangement edits swap in live. Some Session and recording edits can still restart playback.
- **Size.** Up to 128 tracks and 4,096 Arrangement clips. Session has 1,024 scenes and 8,192 slots.
- **Installing.** You build Rusty from source with one script. There is no finished installer.

[Known limitations](docs/KNOWN_LIMITATIONS.md) has the details.

### Where it's going

First comes that acceptance work: recording through to export on real hardware, listening, and packages. After that, stretch for Session clips, wider plug-in and distribution testing, and accessibility. There is no promised date. [Roadmap](docs/ROADMAP.md)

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

Rusty opens an empty project unless you’ve chosen a default template. To hear the built-in song, choose **File → open demo song**, then press <kbd>Space</kbd>. From the repository directory, you can also launch it with `./target/release/daw-ui --demo`.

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

## Free for life

Rusty has no price, no tiers and no subscription, and it never will. The licence, **GPL-3.0-or-later**, guarantees that the code stays open: anyone can read it, change it and share it, and nobody can lock it away.

Development is funded by people who choose to support it. Donations pay for development time, test hardware and, one day, a small team. Code, sounds, testing and honest feedback matter just as much.

- **Sponsor:** [GitHub Sponsors](https://github.com/sponsors/TheGoldiestGoldy)
- **One-off tip:** [Support Rusty on Ko-fi](https://ko-fi.com/rustydaw)
- **Contribute:** read the [contributing guide](CONTRIBUTING.md), then pick an issue or open one
- **Spread the word:** a star helps more people find Rusty

<br>

## Press kit

Rusty is a free digital audio workstation for Linux, written in Rust and available as a development preview.

- **Hear it.** [Watch *Afterburn* play in Rusty](https://thegoldiestgoldy.github.io/Rusty/#listen), [listen to the original project mix](https://thegoldiestgoldy.github.io/Rusty/media/afterburn.m4a) or [download the eight-track project](https://thegoldiestgoldy.github.io/Rusty/media/afterburn.zip). The film brings the grand piano forward with extra hall reverb. Unzip the folder and open `Afterburn.rusty` to remix the original.
- **Play it.** Record a four-bar keyboard part in the [four-track browser studio](https://thegoldiestgoldy.github.io/Rusty/#studio), then export the notes to a clip and edit them. Or build a beat in the [standalone drum sequencer](https://thegoldiestgoldy.github.io/Rusty/#play), then [send it through the effects](https://thegoldiestgoldy.github.io/Rusty/#effects).
- **Show it.** [Arrangement](site/media/app/arrangement.webp), [drum sequencer](site/media/app/beats.webp), [piano roll](site/media/app/notes.webp), [Session](site/media/app/session.webp), [mixer](site/media/app/mixer.webp), [master chain](site/media/app/master.webp) and [effect pictures](site/media/faces.gif), all captured from the running app on 26 December 2026. [Instrument and asset credits](THIRD_PARTY_NOTICES.md)
- **Test a Linux audio trade-off.** On an AIR 192|6 at 44.1 kHz with 32 frames selected, raising the output request to 256 frames brought the first 100 ms of playback from zero exact matches in six starts to six in six. Median time from pressing Play to signal on the PulseAudio stream monitor rose from 16.95 to 22.27 ms. [Repeat the test on another interface](https://github.com/TheGoldiestGoldy/Rusty/pull/202). The measurement ends at the stream monitor. Physical output latency remains unmeasured.

<br>

## How it got here

Rusty began on 16 November 2026 with a native audio engine and a musical time model.

<details>
<summary><b>The story so far</b></summary>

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
| 10–12 Dec | Tempo and meter maps, loop takes, Arrangement editing, Session recording, controller mapping, LV2, presets, recovery and portable projects. Session performances record into the Arrangement |
| 13–19 Dec | Audio stretch and pitch, thirty track colours, a Library that indexes your folders, Recover Session, one-drop mastering chains and steadier ALSA, JACK and PulseAudio playback |
| **23–26 Dec** | **Effects with pictures**, one row of equal device boxes, eleven kits in the drum sequencer, a quicker piano roll, the MON switch, optional limits on plug-ins, and audio, plug-ins and file windows that no longer freeze the app |

</details>

The full record, with every report and screenshot, is in the [development story](docs/DEVELOPMENT_STORY.md) and [agent reports](docs/agent-reports/README.md).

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
| [`daw-plugin-host`](crates/daw-plugin-host) | Isolated CLAP, VST3 and LV2 scanning, offline rendering and the realtime plug-in worker |

[Architecture](docs/ARCHITECTURE.md) · [Audio engine](docs/AUDIO_ENGINE.md) · [Project format](docs/PROJECT_FORMAT.md) · [Documentation index](docs/README.md)

**How we build it.** Rusty is developed with AI coding agents working in small, reviewed steps, with a person making every musical decision and doing the listening. Every change keeps its tests, its report and its evidence in this repository, so you can see exactly how each part came to be.

<br>

## Credits and licence

Rusty is free software under the [GNU General Public License v3.0 or later](LICENSE).

For every binary release, the corresponding source is the repository tree at the same release tag on [TheGoldiestGoldy/Rusty](https://github.com/TheGoldiestGoldy/Rusty/tags). Release archives must keep `LICENSE`, `THIRD_PARTY_NOTICES.md` and `THIRD_PARTY_LICENSES.txt` beside the binaries.

[Rusty Tines 73](docs/TINES_73.md) uses [jRhodes3d](https://github.com/sfzinstruments/jlearman.jRhodes3d) stereo samples by **Jeffrey Learman**, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The build converts the FLAC files to PCM without loss. Rusty adapts the CC0 key and velocity mapping and adds effects.

LDR-3 adapts the MIT-licensed [rusted-moog](https://github.com/gpasquero/rusted-moog) by **gpasquero**. It includes the 37 original factory patches and one Rusty variation.

PNO-1, EPN-1, SYN-1 and FM-1 are Rust ports of the MIT-licensed mda Piano, ePiano, JX10 and DX10 by **Paul Kellett**, via **Matthijs Hollemans**' JUCE edition. Nine of the factory drum kits are original synthesis. The other two are CC0 recordings: Big Rusty Drums and [Virtuosity Drums](https://github.com/sfzinstruments/virtuosity_drums), with their sources in [CONTENT_SOURCES.json](CONTENT_SOURCES.json). Interface fonts are Familjen Grotesk, Doto and Red Hat Mono under the SIL Open Font License. Every dependency is listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md)

<div align="center"><br><sub>Made on Linux, in Rust, in the open.</sub></div>
