# Actual application screenshots

> The sets below are dated records of the build on the day each was captured. Anything dated before 13 December 2026 shows an earlier design (orange text throughout, sliders, grey panels) and is kept as evidence, not as the current look. The newest set is first.

## 26 December 2026 — effect pictures, equal device boxes and Afterburn

Release builds of `main` at `1c2f1ed` and `bcc1507`, captured on a private X11 display with a private null audio sink and a disposable home folder. The projects are *Afterburn* (the download on the website) and a small project with the six pictured effects in one chain. The master, Grand channel, drum rack and device shots in the PDF screen tour and film show `bcc1507`. The remaining gallery and instrument stills are from `1c2f1ed`. They show appearance and visible state, not audio quality or measured latency. Crops leave out the status row, because a loaded capture machine counts dropouts into it.

- [Arrangement with the mixer, playing](../site/media/app/arrangement.webp)
- [Session, scene 3 playing](../site/media/app/session.webp)
- [Mixer, playing](../site/media/app/mixer.webp)
- [Drum sequencer on Big Rusty Drums, playing](../site/media/app/beats.webp) and [its kit menu](../site/media/app/kits.webp)
- [Piano roll with velocity](../site/media/app/notes.webp)
- [Master chain in the Channel](../site/media/app/master.webp)
- [PNO-1](../site/media/app/pno-1.webp), [EPN-1](../site/media/app/epn-1.webp), [SYN-1](../site/media/app/syn-1.webp) and [FM-1](../site/media/app/fm-1.webp)
- [Top bar](../site/manual/img/topbar.webp), [effects in the Channel](../site/manual/img/channel.webp), [drum rack](../site/manual/img/drumrack.webp) and [Library mastering chains](../site/manual/img/library.webp)
- [The six effect pictures moving](../site/media/faces.gif). The loop shows the displays and knobs cropped from the running app as a knob was dragged. The frames were assembled into a loop that plays forwards and then backwards, so its speed isn't the app's.

`site/media/og-faces.png`, the picture shown when somebody shares the website, is not an app capture. It is rendered from the website's own drawings in `site/fx.js`.

## 13 December 2026 — final UI retouch (launch 310)

Release build of the readability-pass head (`be5cb5e`, merged as `c355e82`), captured with `scripts/showcase/capture.sh` on a private X11 display with a null audio sink and a disposable home folder. The project is the generated *Ember Night* showcase. The explainer still uses these pictures. They show appearance and visible state, not audio quality or measured latency.

- [Arrangement, playing, 1540×940 at 2×](screenshots/2026-12-13-final-retouch/arrangement.jpg)
- [Session grid, scene 1 launched](screenshots/2026-12-13-final-retouch/session.jpg)
- [Mixer, playing](screenshots/2026-12-13-final-retouch/mixer.jpg)
- [Piano roll with velocity lane](screenshots/2026-12-13-final-retouch/piano.jpg)
- [Step sequencer on the Drums track](screenshots/2026-12-13-final-retouch/steps.jpg)
- [Settings, audio page](screenshots/2026-12-13-final-retouch/settings.jpg)
- [Volume and pan automation lanes under Drums](screenshots/2026-12-13-final-retouch/automation.jpg)
- Channel views in a tall 1540×1300 window so nothing is clipped: [Drums (drum rack and COMP)](screenshots/2026-12-13-final-retouch/channel-drums.jpg), [Bass](screenshots/2026-12-13-final-retouch/channel-bass.jpg), [Pad (SYN-1 and a COMP keyed from the drums)](screenshots/2026-12-13-final-retouch/channel-pad.jpg), [Bells (FM-1, Guitar Reverb and Delay)](screenshots/2026-12-13-final-retouch/channel-bells.jpg)

## 2 December 2026 — factory previews and player (launch 22a)

Debug build under Xvfb/X11 with the fixture content root. No usable audio output, so the player shows the real stream error instead of pretending to play.

- [`screenshots/2026-12-02-previews/factory-preview-1280x800.png`](../docs/screenshots/2026-12-02-previews/factory-preview-1280x800.png) — Factory list, sample detail, credits button and pinned player at 1280x800.
- [`screenshots/2026-12-02-previews/factory-preview-1540x940.png`](../docs/screenshots/2026-12-02-previews/factory-preview-1540x940.png) — same state at the default window size.


These are captures of compiled native Rusty windows. No generated concept art is presented as working UI. Images demonstrate appearance and visible state, not audio quality, measured latency or interaction correctness.

## 2 December: approved layout phase 2 (launch 01a)

Debug build of the 01a branch merged with `main` at `ec602d8`, captured under X11/Xvfb with no usable audio device. The demo project is the only content. These show the approved C6 phase-2 decisions: Library rows say `DRAG` and a click only selects; the Arrangement header keeps count and Zoom without duplicate SNAP/LOOP/instruction; Session/Mixer no longer repeat global track-add or Mixer keys; the permanent piano instruction line is gone; and the narrow velocity tools sit behind `TOOLS ▾`.

- [Arrangement at 1280×800](screenshots/2026-12-02-layout/arrangement-1280x800.png)
- [Arrangement at 1920×1080](screenshots/2026-12-02-layout/arrangement-1920x1080.png)
- [Session + Mixer at 1280×800](screenshots/2026-12-02-layout/session-mixer-1280x800.png)
- [Session + Mixer at 1920×1080](screenshots/2026-12-02-layout/session-mixer-1920x1080.png)
- [Clip actions first, track actions in the `Track ▸` submenu, 1280×800](screenshots/2026-12-02-layout/clip-menu-1280x800.png)
- [Local `TOOLS ▾` menu keeps every velocity tool reachable, 1280×800](screenshots/2026-12-02-layout/midi-tools-menu-1280x800.png)
- [Before phase 2, installed `1e9bc35`, 1280×800](screenshots/2026-12-02-layout/before-1280x800.png)
- [Before phase 2, installed `1e9bc35`, 1920×1080](screenshots/2026-12-02-layout/before-1920x1080.png)

The top-bar controls keep their positions between the before (`1e9bc35`) and after (`ec602d8`) pairs; row 2 is pixel-identical and row 1 differs only in the build SHA label and hover-help text. Only the Arrangement header and lower panels changed. Xvfb had no usable audio, so no audition, playback or latency claim comes from these images.

## 29 November: velocity editor and controller lanes

Debug build under Xvfb (1600x1000 screen) with no audio device. One 19-note clip with a crescendo and a chord at bar 3. The bottom editor and the lane were made taller by dragging their grips. The first capture shows VELOCITY stems with ember heads; the chord's stems spread apart so each one can be grabbed. The second shows the PITCH BEND lane after DRAW was turned on and a wave was painted with the mouse. The dashed line is the centre (0), the RANGE key reads ±2 st, and the readout shows the raw bend value under the pointer.

![VELOCITY lane under the piano roll with stems, lane keys and velocity tools](screenshots/ember-grid-velocity-lane.png)

![PITCH BEND lane with a hand-drawn wave, DRAW on and the RANGE key](screenshots/ember-grid-pitch-bend-lane.png)

## 29 November: Groove and swing

Debug build under Xvfb at 1540x940 with no audio device. A two-track fixture project at 96 BPM with the project SWING at 60% on the 1/16 grid (second row of the top bar). The HATS clip is open in the piano roll; ember ghost outlines mark where each off-beat hat plays, to the right of its stored position. The GROOVE picker reads PROJECT and shows the swing it follows, with COMMIT GROOVE next to it.

![Top-bar SWING knob at 60% and piano-roll ghost markers on swung hats](screenshots/ember-grid-swing.png)

## 29 November: DRUM RACK and SAMPLER

Debug build under Xvfb at 1540x940 with no audio device, so no pad LEDs are lit. The DEVICE tab shows the factory kit on the rack (Closed Hat selected; hats in choke group 1), and a SAMPLER opened from a Library sample with the loop on.

![DRUM RACK device with 4x4 pads, waveform and pad knobs](screenshots/ember-grid-drum-rack.png)

![SAMPLER device with start, end and loop markers, knob rows and keyboard](screenshots/ember-grid-sampler.png)

## 30 November: launch captures (README and tour site)

The images, GIF, video and song in [`site/media/`](../site/media) come from a release build of `claude/project-thread-1lmm40` at `7c38d5c` (wave 1 plus the built-in instruments), captured by [`scripts/showcase/capture.sh`](../scripts/showcase/capture.sh). The script generates the *Ember Night* showcase project with `cargo run -p daw-engine --example showcase_project`, runs Rusty under Xvfb at 2x scale with a PulseAudio null sink, drives it with xdotool, and records the null sink's monitor, so the sound in `rusty-playing.mp4` and `ember-night.mp3` is the engine's real output. Re-run the script to refresh them; coordinates assume the default window size.

## 29 November: Ember/Grid redesign

These are debug builds of branch `claude/project-thread-3mmu64`, captured under Xvfb at 1600x1000. They play the built-in demo through a PulseAudio null sink, so no speakers were involved. The meters show real engine peaks. Nothing in them is mocked.

### Arrangement, stopped

The first clip is selected, and the quick-start guide is open.

![Ember/Grid arrangement with dot-grid lanes, header-band clips and crop-mark selection](screenshots/ember-grid-arrangement.png)

### Arrangement, playing

The playhead wake and the per-track meters are visible.

![Ember/Grid arrangement while playing, with the playhead wake](screenshots/ember-grid-arrangement-playing.png)

### Mixer, playing

The channel meters follow the faders (100%, 34% and 22%).

![Ember/Grid mixer with live per-channel segment meters](screenshots/ember-grid-mixer-playing.png)

### Session

![Ember/Grid session grid with header-band clip slots and launch keys](screenshots/ember-grid-session.png)

### Loop bracket, automation lanes and piano roll (29 November, stacked PR)

Debug build under Xvfb at 1600x1000, demo project with a loop from bar 2 to bar 6, a volume lane on track 1 and a pan lane on track 2. The loop key in the transport and the toolbar key are lit; the amber bracket sits in the top band of the ruler. The piano roll below uses the light-chassis keyboard, dot grid, bone notes and the root-row highlight.

![Loop bracket, automation lanes and Ember/Grid piano roll](screenshots/ember-grid-loop-automation-piano.png)

### COMP device

The needle rests at 0 because the container has no audio device, so nothing was playing.

![COMP device with gain-reduction needle and five knobs](screenshots/ember-grid-comp.png)

### COMP sidechain (29 November, wave 1 lane B)

Debug build under Xvfb at 1600x1000, demo project. COMP on Sine Bassline keyed from Demo Sine Synth. No audio device in the container, so the needle and key LED are at rest.

![COMP with SIDECHAIN KEY selector, LISTEN, KEY HPF and KEY GAIN](screenshots/ember-grid-comp-sidechain.png)

### Loading window (29 November, wave 1 lane B)

Debug build under Xvfb/X11 at 1600x1000, opening a project with six audio files. The bar is at the PROJECT stage while the audio decodes on a worker thread.

![Small loading window: RUSTY dot-matrix wordmark, version, segmented ember progress bar at PROJECT](screenshots/loading-window.png)

With ALSA configuration removed, the audio stage fails and offers RETRY and CONTINUE.

![Loading window with AUDIO ENGINE failed, RETRY and CONTINUE keys](screenshots/loading-window-failed.png)

The main window after the loading window finished, at 1540 x 940 and centred.

![Main window opened after loading, project with audio track](screenshots/loading-then-main-window.png)

### Hover-help readout (29 November, wave 1 lane B)

Debug build under Xvfb at 1600x1000, demo project with COMP and EQ3 on Sine Bassline. The readout sits in the top bar just left of the output scope. At 1540 px the pointer rests on the COMP RATIO knob; the readout shows the live value.

![Hover-help readout at 1540 px describing the COMP RATIO knob](screenshots/hover-help-readout-1540.png)

At 1280 px the keys and LCDs are trimmed and the readout narrows; here the pointer is on a track's mute key.

![Hover-help readout at 1280 px describing a track mute key](screenshots/hover-help-readout-1280.png)

## 22 November: microphone workflow candidate

The mic agent captured these in a native GUI acceptance run against base `bf52dee0003b` plus its working-tree mic changes. The title's base SHA alone does **not** reproduce that candidate. These captures predate the final combined mic/seek snapshot and are labeled accordingly. The QA media itself is not published.

### Input signal before recording

![Input 1 mono selected and track meter showing signal while stopped](screenshots/2026-11-22/mic-input-meter.png)

### During capture

![Track REC timer, live input level and growing waveform during capture](screenshots/2026-11-22/mic-recording.png)

### Physical channel selection

![Physical input mono and stereo choices](screenshots/2026-11-22/mic-channel-selection.png)

### Saved take reopened

![Recorded take after saving and reopening](screenshots/2026-11-22/mic-take-reopened.png)

## 21 November: integrated baseline

These are native integration captures associated with source `028e2b1a8cd530af99fcc5e0910a930b075e1167`, before the 22 November recording/seek follow-ups. See the [baseline report](agent-reports/2026-11-21-beta-integration-followup-report.md).

### Arrangement and editing

![Arrangement with audio and MIDI clips](screenshots/beta1-arrangement-batch-1540.png)

### Session and mixer

![Independent Session scenes with mixer strips](screenshots/beta1-session-playing-1540.png)

### Compact native effects

![Native EQ and effects in compact Devices window](screenshots/beta1-fx-chain-980.png)

### SoundFont instrument controls

![SoundFont instrument panel](screenshots/beta1-soundfont-1540.png)

### Explicit export limitation

![Export guard for enabled live inserts](screenshots/beta1-export-guard-1540.png)

## Historical visuals

The `midnight-ember-*` captures date to the 17 November UI phase; `showcase/*2026-11-19.png` captures date to 19 November. They are retained for history, not used as proof of current feature completion. Original dimensions and pixels are retained; no decorative UI was painted into these captures.
