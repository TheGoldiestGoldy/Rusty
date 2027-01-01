# Rusty Agent Report: 2027-01-01 / A knob turned in a plug-in's own window stays

> **Status:** Implemented and tested locally for CLAP and VST3. Not reviewed, merged or installed.
> **Workspace:** `~/checkouts/b10-knob`, branch `claude/b10-plugin-window-values`, started from `e35b12a`, merged with `main` `782ee54`
> **Agent and date:** Claude (omp), two writers, 31 December 2026 and 1 January 2027

## 1. What I implemented

Stop parks the sound stream. The plug-ins stay loaded but get no blocks, and many plug-ins take a value from their own window only in a block. A knob turned there while stopped was therefore neither saved nor played.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| A block for a stopped plug-in | `daw-plugin-host/src/idle_block.rs` (new), `clap_host.rs`, `clap_stream.rs`, `vst3_stream.rs` | A CLAP plug-in that asks with `request_process`, and a VST3 plug-in whose editor reported edits, gets one silent block of 128 frames: no events, nothing rolling, its output thrown away. | Working |
| A save right after Stop | `idle_block.rs`, `clap_stream.rs`, `vst3_stream.rs` | A state asked for while a plug-in is still owed a block is saved after that block. | Working |
| The last value of a drag | `daw-engine/src/live_plugin.rs` | Every value the plug-in reports for the knob touched last counts as set by hand, until automation takes the knob over, another one is touched, or the same one is turned on Rusty's card. | Working |
| A quick turn | `clap_stream.rs` | LSP's CLAP plug-ins leave out the gesture of a turn that begins and ends between two blocks of a stopped plug-in. One knob that moved alone in such a block counts as turned by hand. | Working |
| A slow plug-in | `daw-ui/src/studio_live_plugins.rs` | The answer to a control packet may take 2.5 s, as a first block may. It was 150 ms, after which the plug-in was dropped. | Working |
| VST3 library | `third_party/vst3-host`, noted in `RUSTY-PATCH.md` | `LiveProcessor::has_editor_edits`. | Working |

Decisions:

- **A stopped plug-in gets at most ten blocks a second, and one for each save.** It gets none until 250 ms after the last block of the stream. Control packets also travel while the song plays, and a silent block between two playing ones would be heard.
- **A VST3 plug-in gets a whole block, not one without samples.** LSP's plug-ins read parameters only inside their sample loop. The empty block took the edit out of the queue and lost it. The empty block also told the plug-in that the song was still playing.
- **A save waits for the owed block instead of the 250 ms getting shorter.** That is a quarter of a second at most, and only for a knob turned just before. The limit for a plug-in's answer is 1.2 s. When all plug-ins are asked together, the waits run side by side. When a save asks them one after the other, the quarter second has passed for the later ones.
- **Play starts new plug-ins,** so nothing that a silent block moves on, an echo say, is heard. Checked in the code: `studio_plugin_start.rs` `spawn` starts a worker for every plug-in, and `acquire_driver` in `studio_output.rs` keeps the stream only and replaces its graph.

One existing test of this branch changed: the saves of `a_plugin_that_asks_for_ever_gets_a_block_per_save_and_ten_a_second` that are made while playing now keep the stream playing until the answer is there. Before, the test sent no block for as long as it took, which is a stopped stream.

## 2. Current state and screenshots

Nothing on the screen changed. Measured in the compiled app on a private display with a private sound server and a throwaway home: LSP Compressor Stereo, its Output knob turned from 0 to 6 dB in its own window. The table shows the value in the saved file. Before is the installed `e35b12a`, after is build `764066c`.

| Case | CLAP before | CLAP after | VST3 before | VST3 after |
| --- | --- | --- | --- | --- |
| stopped, turn, Ctrl+S | 0 | 6 | 0 | 6 |
| stopped, turn, wait 1 s, Play | 0 | 6 | 5.5 | 6 |
| turn while playing, Stop, Play | 0.5 | 6 | 0.5 | 6 |
| stopped, quick turn, Ctrl+S at once | 0 | 6 | 0 | 6 |
| first, quick turn, Play at once | 3 | 6 | 3 | 6 |
| first, turn, Play | 0.5 | 6 | 0.5 | 6 |
| stopped, turn, Delete, Ctrl+Z | 0 | 6 | 0 | 6 |

The same turn in less than 0.1 s, then Play about half a second after letting go, was lost in 3 of 5 tries with CLAP on build `fa0ec21`. It is now kept in 5 of 5 with CLAP and 5 of 5 with VST3.

The sound itself, recorded at the private sound server: the song played, stopped, the knob turned by 6 dB, and played again. The second pass was 6 dB louder with CLAP (-21.9 to -15.8 dB) and with VST3 (-22.6 to -16.6 dB).

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| New tests before the fix | the first version's nine on the base; the four of the second round on its code: a save right after Stop with one and with two slow plug-ins, a save while playing, a late report after Rusty's own knob; the two for a turn without a gesture | All 15 failed as expected |
| VST3 test plug-in that ignores empty blocks | `vst3_editor_playback.py`, `check_window_edit_while_stopped`, with the earlier worker, then with the new one | Before: gain 1.0 after a block of 0 samples that said "playing, recording, looping". After: the value is in the state after one block of 128 frames with none of the three. Both component layouts, pipe and shared memory, 30 checks each |
| The seven cases above | `writer/rig/matrix.sh after` | 14 of 14 kept |
| Stopped, quick turn, Play at once | `m.py clap` and `m.py vst3`, `quick-stopped-play` | 10 of 10 kept |
| A plug-in that asks for a block every 5 ms | `asks2.py windowquit`, `top -b` over 10 s each | Window open: 97 blocks in 10 s, 0.5 % of one core for the audio thread. Window closed: no block, and 0.4 % of one core for the whole worker, the same as when it asks for nothing |
| Presets, for the record | `pre2.py`, `pre3.py`, preset "Bass - Punchy" | Chosen while stopped and saved with Ctrl+S: now whole in the file, and still there after Play. Before, it was lost. Play without a save still loses it (section 4) |
| Format, Clippy, every test, `rt_no_alloc`, scripts, layout, licences | the commands in `AGENTS.md`, through the launch run's `fits.py` | They run on the commit that holds this report. The results are in the launch run's handoff `B10.md` |
| Listening, a real sound card, a plug-in that is not from LSP | none | Not tested |

With the plug-in's window open, the worker used several cores in both cases, asking or not. That is LSP drawing its window without a graphics card on the private display.

An earlier measurement saw blocks go on after the window was closed. The cause was the measurement: `xdotool windowclose` destroys the window from outside, which no desktop does, and the worker went on drawing. Closed as a person closes it (`windowquit`), the worker closes its editor and Rusty stops asking.

Scripts, logs and pictures: `~/.local/state/rusty-launch-run/b10-20261231/writer/`.

## 4. Known issues and limitations

- A preset chosen in the window and then Play, without a save between, still plays the old sound. That is board item B13.
- Export and bounce while stopped do not ask the plug-ins yet. That is B01.
- Play pressed within about 0.2 s of letting go, while stopped, can still start with the value just before the last one. Rusty looks at an open window ten times a second, and the last value needs two looks. B13 asks the plug-ins at Play, which closes this.
- A plug-in that moves several knobs at once without a gesture, while stopped, is not counted as turned by hand. Ctrl+S keeps them; Play without a save does not.
- A window destroyed from outside, without a request to close, leaves the plug-in's editor running and its card showing it as open. No desktop was seen to do that, and it was so before.

## 5. What remains: next priorities

- P1: B13, presets and Play. P1: B01, export and bounce while stopped.
- For the owner: turn a knob in a plug-in's own window while stopped, press Play and listen. Then do it again with Ctrl+S, close Rusty and open the song.

## 6. Git state and deliverables

- Branch `claude/b10-plugin-window-values`. Committed: yes. Pushed: no.
- Changed: the files in section 1, their tests and test plug-ins, `CHANGELOG.md`, `docs/AUDIO_ENGINE.md`, this report.
- The test song, home folder and sound server were made for this. No user file was opened. The report holds no private details.

## 7. Next-agent handoff

Read `run/handoffs/B10.md` of the launch run. B13 builds on this branch: `plugins_ready` has to ask the parked plug-ins before Play replaces them, and the save that waits for an owed block covers that question too. The VST3 harness builds its test plug-in itself; `writer/harness.sh` runs it through `fits.py`.
