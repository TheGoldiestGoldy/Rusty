# Getting started with Rusty

## Starting the app

Open your app menu and search for **Rusty**. If you built it from source, launch `./target/release/daw-ui` from the repository directory. See the [build instructions](../README.md#build-and-run) or [desktop install guide](RUSTY_DESKTOP_INSTALL.md) if you haven’t installed it yet.

## Playing music

Rusty opens an empty project unless you’ve chosen a default template. To hear the built-in starter song, choose **File → open demo song**, then press **Space**. From the repository directory, you can also run `./target/release/daw-ui --demo`. Press **Space** again to stop or **Home** to return to the start.

[*Afterburn*](https://thegoldiestgoldy.github.io/Rusty/#listen) is a separate downloadable project. Unzip it and open `Afterburn.rusty` in Rusty.

If the starter song doesn’t play after you open it, check your output in **Settings → Audio → Devices**.

## Audio files

Use **＋ Import audio**, choose an indexed sample in the Library on the right, or drop a WAV/FLAC/MP3/OGG file from your file manager. A dropped file lands on what is under the pointer: an audio track, a drum pad, a sampler or an empty Session slot. Empty space makes a new audio track, and a folder dropped on the Library is added to its places. Track headers integrated into the arrangement support live volume, pan, mute, solo and deletion through the track context menu. Clips can be moved on a snap grid. Click a clip to inspect it, or click empty timeline space to seek.

Files are decoded off the audio callback to in-memory stereo buffers. This is not streaming and can consume substantial RAM on long recordings. Sample-rate conversion is currently basic linear resampling.

## Recording a microphone

1. On the Audio track, open the small input drop-down and pick the interface and input, for example `AIR 192|6 · in 1`. A new empty audio track already takes the first free input (IN 1, then IN 2) and asks which one to share when all are in use. The same drop-down is on the Mixer strip, the Session header and the empty-track panel. On the AIR 192|6, **Input 1 (Mono)** and **Input 2 (Mono)** record one channel at its incoming level. **Stereo 1–2** preserves the pair.
2. Press ● in the track header to arm it. Arming only chooses what Record captures. Press **MON** next to the input meter to hear the input through the track's own effects, fader and pan, with the song stopped or playing. MON is off on every new, copied and opened track, and it goes off when the input changes or its device disappears. The input meter shows signal before recording; check the interface gain if it stays low. Use headphones when the mic is near the speakers.
3. Press **REC**. Follow the elapsed capture time and growing waveform on the recording track. **Stop** or **Pause** finalizes the WAV and places it in Arrangement.
4. To check the take by itself, solo the track, center its pan, return to the clip, and press **Play**. A mono take plays in both channels at centered pan. Save the project, and use **File → Export Arrangement to WAV** for a stereo mixdown.

**CNT** cycles off, 1, 2 and 4 bars. Press Record and wait for the negative bar count to finish. **PUNCH** enables the red bracket. Drag its ends along the lower edge of the Arrangement ruler. Playback starts before punch-in, and audio or MIDI is kept from punch-in through the frame immediately before punch-out.

## MIDI and scale-aware piano roll

Connect a hardware keyboard in **Settings → Devices**, select a MIDI track, and play. Press **CAPTURE** or **Ctrl+Shift+R** to save recent input as an editable Arrangement clip. If you played while stopped, the first event lands at the playhead. A steady pulse can set the tempo of an empty project. During playback, Capture keeps the latest passage at its original timeline position.

Select **＋ MIDI** to add a MIDI clip, or select the demo track. In the bottom **Clip editor**, double-click empty grid space to draw a note, drag notes to move them, drag either end to resize, or right-click/Delete to remove them. A single click on empty grid clears the selection and sets the paste line. Resizing a selected note changes every selected note by the same amount, in one undo step. **Alt+scroll** makes the pitch rows taller or shorter around the pointer. Choose root and scale mode; **Highlight** colors in-key notes, **Fold** hides out-of-scale rows, and **In key** prevents drawing outside the scale. Adjust note length, snap grid (1/4 to 1/32), duplicate a note or edit velocity. Press Play to hear the MIDI instrument.

Shift-click MIDI clips in Arrangement to open them together. Note colors identify which clip owns each note. Use the clip selector to choose where new notes and controller edits go. **VIEW** offers note names, velocity colors, and read-only ghost notes from the active track or tracks you choose. Session ghosts align to the start of the active clip. The chord readout follows your selection or the playhead.

Use **TOOLS** to quantize, change lengths, transform notes, stamp chords, or create a Euclidean rhythm from the focused note. Quantize uses **GRID** and remembers strength, swing, endpoints, and humanize settings. Swing at 50% is straight. Each applied tool can be undone in one step.

With the Piano Roll focused, **Q** opens Quantize for the selection or active clip. **Alt+arrows** move selected notes by one grid step, **Shift+Alt+arrows** move them by one MIDI tick, and **Ctrl+arrows** shift them by an octave. **Shift+Left/Right** shorten or lengthen the selected notes by one grid step, and so does **Alt+Space+Left/Right** where the desktop passes Alt+Space on (GNOME keeps it for the window menu unless you change that). **TOOLS** has the same two steps. **D** duplicates the selection after its time span, and **1–9** set velocity from 10% to 90%. **Esc** exits chord stamp mode.

## Save / Open

**Save** and **Save As** create JSON project documents, containing tracks, clip paths, note events, BPM, level/pan, and scales. Source audio is referenced by its existing file path, not embedded in the project; keep source files in place. **Open** loads these JSON projects.

The current project format now persists track mute and solo settings but does not bundle sample caches. It is not an Ableton .als file.

## Shortcuts

- Space: Play/Stop (unless editing text)
- Delete or Backspace: remove what is selected. That can be clips, notes, automation points, the orange device in **Channel**, or a channel, after a question.
- F1 or Ctrl+/: search Settings, hover explanations, manual excerpts and shortcuts. Press Enter when the top result is a setting to jump to it.
- Tab: Arrangement/Session overview (unless editing text)
- Shift+Tab: Clip/Device detail (unless editing text)
- Ctrl+F: Browser search
- Ctrl+S: Save
- Ctrl+O: Open

## Session / Live grid
Switch to **Session** with Tab or the view button. Click a clip's ▶ to launch it, click **▶ Scene** to play a row, or use track **■** and **Stop all** to stop playback. Click an empty slot immediately after the last clip in a track to create a new MIDI clip or import an audio file. Active clips show a progress line. **Current limitation:** live clip/scene changes now queue to a future bar with 128-frame gain ramps, but have not been qualified for glitch-free gigs. Session slots still share the same clips as Arrangement; changing views restarts playback.

## Browser and plugins
The Library indexes samples, local SoundFont banks and discovered plug-in bundles. Click a sample to import it, or choose a General MIDI bank and preset in Devices → Instrument. Use Devices → Plug-ins to inspect and assign a supported CLAP or VST3 class. Arrangement export requires bypassing enabled live inserts and importing printed audio when the mix needs those parts. See the [feature matrix](FEATURE_MATRIX.md) and [Beta 1 decision](BETA1_RELEASE_DECISION.md) for tested combinations and current limits.

## Smoke test

From a terminal, run:

```bash
~/Projects/rust-daw/scripts/start-slate-studio.sh --smoke-audio
```

This produces a short low-volume A4 MIDI note through the native backend and reports a nonzero output peak. The result does not guarantee audible external routing, round-trip latency or glitch-free playback.


## UX reviewer build

Run `./scripts/start-ux-review.sh` or use the **Rustie UX Review** GNOME app entry. The launcher creates (only when absent) a reproducible 4-track, two-scene test project in `~/Music/Rustie UX Review`, checks its JSON/PCM decode, and loads the saved project directly with `--project`. Follow `docs/UX_REVIEW_PROTOCOL.md` for ten tasks and use `UX_REVIEW_FEEDBACK.md` inside the review folder to collect findings. This does not add missing recording/plugin/export functions.


## Track management / mixer: UX Round 2

Right-click a track name in Arrangement or Session. Create a new MIDI or empty audio track, rename a track, group it into a new bus, move another track into that bus, or remove a group without deleting children. A right-click on an audio track offers importing a clip into that track. Removing a track asks first, because its clips go too. Undo restores everything. The **Mixer** lower-editor tab offers VOL, PAN, M and S for individual and group channels, with a real master peak meter, and appears automatically when switching to Session. Use `docs/UX_REVIEW_ROUND2.md` to assess scrolling/drift and mixing.


## UX review Round 3

The new Mixer is a vertical-fader console in the lower editor; track context menus now work by right-clicking clips and blank track lanes, not just track names. If the Library appears to move sideways, check whether the pane boundary changes: Library width is deliberately controlled by ‹/› beside LIBRARY to avoid the self-expanding panel observed in a user screencast. See `docs/UX_REVIEW_ROUND3.md`.
