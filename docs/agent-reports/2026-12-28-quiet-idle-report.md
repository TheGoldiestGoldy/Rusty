# Rusty Agent Report: 28 December 2026 / Nothing moves while Rusty is idle

> **Status:** Implemented. Owner acceptance is open.
> **Workspace:** branch `claude/quiet-idle`, from `main` at `ae87c6d8`
> **Agent and date:** Claude, 28 December 2026 (UTC)

## 1. What I implemented

The owner decided on 28 December 2026 that animations stop completely while Rusty is idle. Until now small details went on for up to a minute after the last input.

The new rule: a small detail moves only while the playhead or a meter moves, and Rusty has the focus or a plug-in window is open. It uses the frames that these draw anyway and never asks for one of its own. During playback the details on device faces and empty lists still rest after a minute without input, as before. The toolbar display follows the bars for as long as the song plays and Rusty itself has the focus, also as before.

| Area | Exact files under `crates/daw-ui/src/` | Change | Status |
| --- | --- | --- | --- |
| The rule | `studio_repaint.rs` | `repaint::lively` answers whether a detail may move in this frame. It replaces `repaint::idle`, which asked for the next frame of a detail. | Working |
| Toolbar display | `studio_oled.rs` | Stopped, it holds one pose. It used to show another picture every four seconds. | Working |
| Faces | `studio_june.rs`, `studio_tines.rs`, `studio_beat_fx.rs` | JUNE-6 and Rusty Tines 73 blink, and FLANGER, PHASER and AUTO PAN sway, only with the music. The small "still" label in those three effects now appears only with reduced motion. | Working |
| Empty lists | `ember_grid.rs` | The speck of dust above an empty crate drifts only with the music. | Working |
| Tuner | `studio_spatial_devices.rs` | The strobe rests with the meters. It hears tones of about -80 dB, so a quiet hum kept it running. | Working |
| Gain-reduction needle | `studio_devices.rs` | It asks for no more frames once it has arrived. A closed gate reports the same reduction for as long as nothing sounds, and kept the window drawing. | Working |
| Status bar | `studio.rs` | The number of audio callbacks shows only while the song plays. A MIDI keyboard or an armed input keeps the audio engine open after a stop, and the number then counted on by itself. | Working |
| Stopped plug-in | `studio_plugin_render.rs` | After a plug-in's worker has stopped, its card no longer counts the audio blocks without it. That was every block, so the number ran on by itself. A running plug-in still shows how many it missed. | Compiled, not seen in the running app |
| Text fields | `theme.rs` | The cursor stays lit instead of blinking. | Working |
| Design rules | `.agents/skills/rusty-design/` | The skill asked for one idle animation on every screen. It now records the owner's decision. | Done |

## 2. Current state and real screenshots

- [Stopped, just after a click](quiet-idle/stopped.png)
- [Playing](quiet-idle/playing.png)

Both show the release build of this change with a made-up song, in a private home folder, on a private virtual screen, with a private and silent PulseAudio server.

I took ten screenshots a second for six seconds and counted the different ones. JUNE-6 and FLANGER were open. The virtual screen has no graphics card, so the processor does all the drawing and the load is far above that of a real desktop. Only the ratio counts.

| Moment | Before (`ae87c6d8`) | With this change |
| --- | --- | --- |
| Stopped, just after a click | 60 of 60 different, 272% of a core | **1 of 60**, 11% |
| Playing | 59 of 60 different, 289% | 60 of 60, 299% |
| Stopped again, three seconds later | 60 of 60 different, 267% | **1 of 60**, 12% |
| Stopped, with the audio engine still open after one key on JUNE-6 | 60 of 60 different | **1 of 60** |

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Red state | The new tests against the old code | The whole-window test failed ("June moved at 13.1 s"), and so did the ones for the details, the tuner, the needle and the open engine |
| Whole window | `a_stopped_window_shows_one_still_picture` draws the complete interface after a click, checks that the toolbar display, both faces, FLANGER and an empty list are in the picture, and compares every frame | Passed |
| Can that test miss something? | One temporary build with a switch that lets a single detail move again: JUNE-6, Tines 73, FLANGER, the empty list and the toolbar display | The test failed each time, and passed with no switch set |
| Open engine | `an_open_engine_moves_nothing_while_the_song_is_stopped` opens the audio engine on a silent output | Passed |
| Every screen, once | The same comparison as a temporary test over 57 screens: both views with each lower panel, all settings pages, the history, every instrument, effect and MIDI effect. Then 34 of them again with the audio engine open | None moved. Without the engine, none asked for a frame sooner than the background check once a second |
| Interface tests | `daw-ui`, the plug-in worker and the test plug-in, in a private home folder without sound devices | 2,324 passed, 0 failed. In an earlier run one plug-in test, `a_group_knob_turned_while_play_waits_survives_stop_and_play`, needed a second try |
| Rust format, Clippy | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Scripts | `python3 -m unittest discover -s scripts/tests`, `check-source-layout.py`, `check-license-compliance.py` | 101 passed, both checks passed |
| Running app | See section 2 | Verified |
| Real graphics card, sound card, listening | | **Not tested** |
| How it feels | | Owner acceptance, open |

## 4. Known issues and limitations

Some things still draw frames while the song is stopped. These show nothing new by themselves:

- An open spectrum, tuner or EQ curve listens for sound 30 times a second as long as the audio engine is open, because an instrument can be played while the song is stopped. The parameter list of an external plug-in checks for changes just as often.
- Checks for devices, MIDI ports and audio health come once every one to five seconds.

These move because something is going on:

- Meters, the sampler's playhead and the lights of the drum pads, while something sounds. A held key is checked ten times a second.
- The spinning marks next to "inspecting plug-in…" and "processing…", as long as that work runs.
- "run leds" in the arpeggiator's preview, from the click on that button until "stop" or until the preview is hidden.
- The measured output delay on the audio settings page. Its last digit changes now and then while the audio engine is open.
- The tempo of an incoming MIDI clock in the MIDI settings, as long as another device sends one.

Seen and not changed: the tuner's strobe multiplies the deviation by the time since the start of the program. After a long session a tiny change of pitch makes it jump.

## 5. What remains: next priorities

- P1: The owner looks at a stopped and a playing window and accepts or corrects the result.

## 6. Git state and deliverables

- Branch `claude/quiet-idle`, from `main` at `ae87c6d8`, with `main` at `caeaa209` merged in. The interface tests, Clippy, the format check and the script checks ran after that merge. The measurements and the one-off checks in section 3 are from before it. The merge brought only scripts, their tests and a report.
- Changed files: those in section 1 with their tests, `CHANGELOG.md`, `docs/FEATURE_MATRIX.md`, `docs/JUNE_6_PLAN.md`, `docs/TINES_73_PLAN.md`, this report with two screenshots, and its index entry.
- Secret and privacy check: the screenshots show a made-up song in an empty home folder.

## 7. Next-agent handoff

Before a detail blinks, sways or drifts, ask `repaint::lively(ui.ctx())` and draw a still pose otherwise. `repaint::idle` from the report of 27 December is gone. Use `repaint::motion` for the playhead, meters and drags, and `repaint::after` or `repaint::poll` for work that waits. If a new face moves while stopped, add it to `a_stopped_window_shows_one_still_picture` in `studio_repaint_tests.rs`.
