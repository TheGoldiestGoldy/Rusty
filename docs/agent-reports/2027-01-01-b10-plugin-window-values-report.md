# Rusty Agent Report: 2027-01-01 / A knob turned in a plug-in's own window stays

> **Status:** Implemented and tested locally for CLAP and VST3. Reviewed and returned twice (`5be1ec1`, `b2cdfd8`); this version answers both reviews. Not merged or installed.
> **Workspace:** `~/checkouts/b10-knob`, branch `claude/b10-plugin-window-values`, started from `e35b12a`, merged with `main` `fe48420`
> **Agent and date:** Claude (omp), two writers, 31 December 2026 and 1 January 2027

## 1. What I implemented

Stop parks the sound stream. The plug-ins stay loaded but get no blocks, and many plug-ins take a value from their own window only in a block. A knob turned there while stopped was therefore neither saved nor played.

| Area | Files | Change | Status |
| --- | --- | --- | --- |
| A block for a stopped plug-in | `daw-plugin-host/src/idle_block.rs` (new), `clap_host.rs`, `clap_stream.rs`, `vst3_stream.rs` | A CLAP plug-in that asks with `request_process`, and a VST3 plug-in whose editor reported edits, gets one silent block of 128 frames: no events, nothing rolling, its output thrown away. | Working |
| A save right after Stop | `idle_block.rs`, `clap_stream.rs`, `vst3_stream.rs` | A state asked for while a plug-in is still owed a block is saved after that block. | Working |
| The last value of a drag | `daw-engine/src/live_plugin.rs` | Every value the plug-in reports for the knob touched last counts as set by hand, until automation takes that knob over, another one is touched, or the same one is turned on Rusty's card. | Working |
| A turn without a gesture | `daw-plugin-host/src/clap_feedback.rs` (new) | LSP's CLAP plug-ins send no gesture for a quick turn, the wheel, a double-click, a button or a menu. While stopped, a knob that moved alone in its block counts as turned by hand, also when the block holds the end of the drag before, but not while another knob is held. | Working while stopped |
| A save while stopped | `daw-ui/src/studio_plugin_start.rs`, `studio_live_plugins.rs` | Beside the plug-in's state the file keeps only values the plug-in never got. Before, a knob turned earlier could win over a preset chosen after it, when the song was opened again. | Working |
| A slow plug-in | `daw-ui/src/studio_live_plugins.rs` | The answer to a control packet may take 2.5 s, as a first block may. It was 150 ms, after which the plug-in was dropped. | Working |
| VST3 library | `third_party/vst3-host`, noted in `RUSTY-PATCH.md` | `LiveProcessor::has_editor_edits`. | Working |

Decisions:

- **A stopped plug-in gets at most ten blocks a second, and one for each save.** It gets none until 250 ms after the last block of the stream has been run. Control packets also travel while the song plays, and a silent block between two playing ones would be heard.
- **A VST3 plug-in gets a whole block, not one without samples.** LSP's plug-ins read parameters only inside their sample loop. The empty block took the edit out of the queue and lost it. The empty block also told the plug-in that the song was still playing.
- **A save waits for the owed block instead of the 250 ms getting shorter.** That is a quarter of a second at most, and only for a knob turned just before. The limit for a plug-in's answer is 1.2 s. When all plug-ins are asked together, the waits run side by side. When a save asks them one after the other, the quarter second has passed for the later ones.
- **Play starts new plug-ins,** so nothing that a silent block moves on, an echo say, is heard. Checked in the code: `studio_plugin_start.rs` `spawn` starts a worker for every plug-in, and `acquire_driver` in `studio_output.rs` keeps the stream only and replaces its graph.

One existing test of this branch changed: the saves of `a_plugin_that_asks_for_ever_gets_a_block_per_save_and_ten_a_second` that are made while playing now keep the stream playing until the answer is there. Before, the test sent no block for as long as it took, which is a stopped stream.

## 2. Current state and screenshots

Nothing on the screen changed. Measured in the compiled app on a private display with a private sound server and a throwaway home: LSP Compressor Stereo, its Output knob turned from 0 to 6 dB in its own window. The table shows the value in the saved file. Before is the installed `e35b12a`, after is build `1903973`.

| Case | CLAP before | CLAP after | VST3 before | VST3 after |
| --- | --- | --- | --- | --- |
| stopped, turn, Ctrl+S | 0 | 6 | 0 | 6 |
| stopped, turn, wait 1 s, Play | 0 | 6 | 5.5 | 6 |
| turn while playing, Stop, Play | 0.5 | 6 | 0.5 | 6 |
| stopped, quick turn, Ctrl+S at once | 0 | 6 | 0 | 6 |
| first, quick turn, Play at once | 3 | 6 | 3 | 6 |
| first, turn, Play | 0.5 | 6 | 0.5 | 6 |
| stopped, turn, Delete, Ctrl+Z | 0 | 6 | 0 | 6 |

Two more cases came from the review. They were run on build `764066c`, which the review looked at, and on `1903973`. The song was judged after Play, and for the preset also after closing Rusty and opening the saved song.

| Case | CLAP before | CLAP after | VST3 before | VST3 after |
| --- | --- | --- | --- | --- |
| stopped, drag Output, one wheel notch over Makeup, Play | Makeup lost | both kept, 3 of 3 | both kept | both kept, 3 of 3 |
| stopped, drag Attack threshold, drag Output, choose a preset, Ctrl+S, open the song, Play | threshold of the drag, not of the preset | whole preset | threshold and Output of the drags | whole preset |

The same turn in less than 0.1 s, then Play about half a second after letting go, was lost in 3 of 5 tries with CLAP on build `fa0ec21`. It was kept in 5 of 5 with each format on build `764066c` and in 3 of 3 on `1903973`.

The sound itself, recorded at the private sound server: the song played, stopped, the knob turned by 6 dB, and played again. The second pass was 6 dB louder with CLAP (-21.9 to -15.9 dB) and with VST3 (-22.6 to -16.6 dB).

## 3. Verification

| Check | Procedure | Result |
| --- | --- | --- |
| New tests before the fix | the first version's nine on the base; the four of the second round on its code: a save right after Stop with one and with two slow plug-ins, a save while playing, a late report after Rusty's own knob; the two for a turn without a gesture; after the review a click that comes with the end of a drag, a control that follows a drag, a preset in the opened song, and automation of another knob during a drag | All 19 failed as expected |
| After the second review | a control turned without a gesture whose value is reported only after another silent block, in `clap_feedback.rs` and through the real worker with a plug-in that always asks, one control packet every 100 ms, pipe and shared memory | Both failed first, now passed |
| `a_save_right_after_stop_holds_what_every_plugins_window_set_last` | It failed in one full run on `b2cdfd8` and passed alone. Repeated without load it failed in 10 of 25. Its test plug-in became slow while blocks of the playing song were still on their way, and Rusty drops a plug-in that is late then: "worker stopped". The plug-in is now slow only in blocks that do not play | 40 of 40 passed. No limit in Rusty was changed |
| VST3 test plug-in that ignores empty blocks | `vst3_editor_playback.py`, `check_window_edit_while_stopped`, with the earlier worker, then with the new one | Before: gain 1.0 after a block of 0 samples that said "playing, recording, looping". After: the value is in the state after one block of 128 frames with none of the three. Both component layouts, pipe and shared memory, 30 checks each |
| The seven cases above | `writer/rig/matrix.sh after` | 14 of 14 kept |
| The two cases of the review | `review.py`, `after-drag` and `preset-open` | 8 of 8 kept |
| Stopped, quick turn, Play at once | `m.py`, `quick-stopped-play` | 6 of 6 kept |
| While playing, one wheel notch, Stop, Play | `playwheel.py` on build `a715bc5` | Lost with CLAP, kept with VST3. With Ctrl+S before Stop, both kept (section 4) |
| A plug-in that asks for a block every 5 ms | `asks2.py windowquit`, `top -b` over 10 s each | Window open: 97 blocks in 10 s, 0.5 % of one core for the audio thread. Window closed: no block, and 0.4 % of one core for the whole worker, the same as when it asks for nothing |
| Presets, for the record | `pre2.py`, `pre3.py`, preset "Bass - Punchy" | Chosen while stopped and saved with Ctrl+S: now whole in the file, and still there after Play. Before, it was lost. Play without a save still loses it (section 4) |
| Format, Clippy, every test, `rt_no_alloc`, scripts, layout, licences | the commands in `AGENTS.md`, through the launch run's `fits.py` | They run on the commit that holds this report. The results are in the launch run's handoff `B10.md` |
| Listening, a real sound card, a plug-in that is not from LSP | none | Not tested |

With the plug-in's window open, the worker used several cores in both cases, asking or not. That is LSP drawing its window without a graphics card on the private display.

An earlier measurement saw blocks go on after the window was closed. The cause was the measurement: `xdotool windowclose` destroys the window from outside, which no desktop does, and the worker went on drawing. Closed as a person closes it (`windowquit`), the worker closes its editor and Rusty stops asking.

Scripts, logs and pictures: `~/.local/state/rusty-launch-run/b10-20261231/writer/`.

## 4. Known issues and limitations

- **While the song plays, only dragging a knob is kept with every plug-in.** LSP's CLAP plug-ins send no gesture for the wheel, a double-click that resets, a button or a menu. Rusty cannot tell such a value from a knob that moves by itself, and Stop and Play bring the old one back. Ctrl+S before Stop keeps it. It was so before. The coordinator moved it to board item B13, which asks the plug-in at Play.
- A knob turned on Rusty's own card while stopped has not reached the plug-in. The file keeps it beside the plug-in's state, so it wins over a preset chosen after it in the plug-in's window. It was so before.
- A CLAP plug-in that begins a gesture and never ends it: from then on no other control of it counts as turned by hand without a gesture of its own. No such plug-in is known.
- The wheel was measured. That a double-click, buttons and menus behave the same is from LSP's source.
- A plug-in with one knob that moves by itself while stopped, and that asks for blocks, makes that knob count as touched: it becomes the one touched last, the name of the preset shown goes away and the song is marked as changed. No installed plug-in is known to do it.
- A preset chosen in the window and then Play, without a save between, still plays the old sound, except that the knob touched last in the window can have the preset's value. That is board item B13.
- Export and bounce while stopped do not ask the plug-ins yet. That is B01.
- Play pressed within about 0.2 s of letting go, while stopped, can still start with the value just before the last one. Rusty looks at an open window ten times a second, and the last value needs two looks. The coordinator moved this to B13 too.
- A plug-in that moves several knobs at once without a gesture, while stopped, is not counted as turned by hand. Ctrl+S keeps them; Play without a save does not.
- A window destroyed from outside, without a request to close, leaves the plug-in's editor running and its card showing it as open. No desktop was seen to do that, and it was so before.

## 5. What remains: next priorities

- P1: B13, presets and Play. P1: B01, export and bounce while stopped.
- For the owner, dragging only while the song plays (see section 4): turn a knob in a plug-in's own window while stopped, press Play and listen. Then do it again with Ctrl+S, close Rusty and open the song.

## 6. Git state and deliverables

- Branch `claude/b10-plugin-window-values`. Committed: yes. Pushed: no.
- Changed: the files in section 1, their tests and test plug-ins, `CHANGELOG.md`, `docs/AUDIO_ENGINE.md`, this report.
- The test song, home folder and sound server were made for this. No user file was opened. The report holds no private details.

## 7. Next-agent handoff

Read `run/handoffs/B10.md` of the launch run. B13 builds on this branch: `plugins_ready` has to ask the parked plug-ins before Play replaces them, and the save that waits for an owed block covers that question too. The VST3 harness builds its test plug-in itself; `writer/harness.sh` runs it through `fits.py`.
