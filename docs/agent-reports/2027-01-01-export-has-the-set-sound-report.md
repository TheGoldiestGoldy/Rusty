# Rusty Agent Report: 1 January 2027 / An export, a bounce and a freeze have the sound you set

> **Status:** Implemented. Nobody listened: sound was measured in the files.
> **Workspace:** `~/checkouts/b33-export-sound`, branch `claude/b33-export-has-the-set-sound`, base `9a7effa337ec`, main `0e4c64500ca7` merged in
> **Agent and date:** B33Writer, 2027-01-01. After the review: ExportWriter, 2027-01-02

## 1. What I implemented

The fault, measured on the installed version (`9a7effa337ec`): after Play and Stop, a ring turned in a plug-in's own window or a knob turned on Rusty's card was not in an exported file, and the line at the bottom said "exported 1 file(s)". A bounce and a freeze had the same fault. It happened without a connected MIDI keyboard, because then the plug-ins are parked after Stop and the export asked only plug-ins of a running engine.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Ask before the job | `studio_export_sound.rs` (new), `studio_export_dialog.rs`, `studio_track_print.rs` | Before an export, a bounce or a freeze starts, every plug-in that is heard in it is asked for its settings, parked or running. The answers go into the job's copy of the song. The open song is not touched. | Working |
| Knobs that are in no state | `studio_export_sound.rs`, `studio_export.rs`, `studio_live_plugins.rs`, `studio_graph_build.rs`, `studio_rack_plugins.rs`, `studio.rs` | A knob turned on Rusty's card while the song stands still is in no plug-in state. The job's copy carries such values (`pending_plugin_values`), and each offline plug-in has all of them before its first sample. | Working |
| Who is asked | `studio_export.rs` | Only channels that are heard in this render: the ones that sound, and what feeds them through a send, an input tap, a drum pad or a sidechain key. | Working |
| A plug-in that does not answer | `studio_export_sound.rs` | The job does not start. Rusty names the plug-in and its channel. No file and no folder is made. | Working |
| What was undone (after the review) | `studio_plugin_start.rs` (`speaks_for`), `studio_plugin_hand_set.rs`, `studio_plugin_ask.rs`, `studio_export_sound.rs` | Play and every render go by the same rule for whether a running plug-in may say what it sounds like. A knob dragged in the plug-in's own window and undone is not in the file, and a freeze no longer stores it in the song. | Working |
| Play or Ctrl+S during a bounce or a freeze (after the review) | `studio_export_sound.rs` (`PrintSounds`), `studio_track_print.rs`, `studio_plugin_start.rs`, `studio_plugin_params.rs`, `studio_rack_editor.rs`, `studio_midi_map.rs`, `studio_plugin_removal.rs` | What the song only takes over from a plug-in while the render runs is no edit, so the bounce is added. What he sets himself meanwhile still refuses it. | Working |
| Tests | `studio_export_sound_tests.rs` (new), `rusty-test-clap/src/lib.rs`, `ci.yml` | 31 tests. The test plug-in can glide to a new value. CI runs the VST3 way with its fixture. | Working |

Decisions:

- **A fresh plug-in from a state, not values sent into the first block.** The offline plug-in takes the values in silence, hands over its state, and a second one starts from that state. Sent into the first block, a plug-in that glides would glide at the start of the file, and a hand-set value could land after automation of the same knob. Both were seen in tests. The file is then what Play, Stop, Ctrl+S and an export give. A plug-in that keeps no state goes on with the values it took.
- **Nothing is written into the open song.** Before, an export while the song played stored the plug-ins' settings in the song. Now the answers exist only in the copy, and Play still asks for what it needs.
- **Freeze is the exception,** for its own channel: its running plug-ins end with the freeze, so their sound is also stored in the song, as before. Unfreeze brings them back as they sounded.
- **One rule for Play and for a render.** A plug-in goes on with what was undone: undo cannot reach into it. `speaks_for` says whether it may be asked. It may not while it only has what undo or a preset of Rusty's own has replaced, nor while it continues from another state than the song's. Before the review the export had a narrower rule of its own, and a knob dragged in the window and undone was in the file.
- **What counts as an edit during a bounce.** The job remembers the song and the sounds it was made from. When Play, Ctrl+S, a lost device or a Delete stores what a plug-in sounds like, the remembered song follows, unless he has set that plug-in since and the render has another sound of it. Undo and a preset of Rusty's own are not followed either. Everything else in the song is compared as before.
- **Rather one plug-in too many than one too few.** A muted channel inside a group that sounds, a muted stem and a post-fader send of a muted channel are asked although they are not heard. Asking costs a moment; not asking would bring the earlier sound back.
- **Words:** "can't export: TubeEqBtw on KNOB did not answer. press play and try again, or turn it off." Turning it off always helps, also with a plug-in that never answers. It follows the error pattern of the design skill. The plug-in's name stands as it is written on its card.
- **Consolidate asks nobody.** It renders the clips without the channel's devices.

## 2. Current state and real screenshots

The release build `Rusty v0.1.0-dev (44b9056f4cfe)` ran on a private display with its own sound, its own home folder and a copy of the test song. Output PulseAudio at 44100 Hz, as in the morning's measurement (`EXPORT.md` of the morning run). Channel KNOB alone (solo), loop bars 117 to 121, mixdown of the loop bracket, 32-bit float WAV. "Ring" is High Boost turned in TubeEqBtw's own window, "card knob" is High Boost turned on Rusty's card. The numbers are the level of the whole file and of the part above 5 kHz, in dB. One run each unless it says otherwise.

| Case | What was done | Installed `9a7effa` (morning run) | This build | This build, MIDI input connected |
| :-- | :-- | :-- | :-- | :-- |
| 0 | nothing | -27.1 / -31.8 | -27.09 / -31.80 | -27.09 / -31.80 |
| 1 | just opened, ring up, export | -25.5 / -28.6 | -25.54 / -28.56 | -25.54 / -28.56 |
| 2 | just opened, ring up, Ctrl+S, export | -25.5 / -28.6 | -25.54 / -28.56 | not run |
| 3 | just opened, card knob, export | -22.2 / -26.9 | -22.17 / -26.93 | -22.17 / -26.93 |
| 4 | just opened, card knob, Ctrl+S, export | -22.2 / -26.9 | -22.17 / -26.93 | not run |
| 5 | just opened, card knob, Play 2 s, Stop, Ctrl+S, export | -22.2 / -26.9 | -22.17 / -26.93 | not run |
| 6, 6b | Play, Stop, ring up, export | -27.1 / -31.8, **not in the file** | -25.54 / -28.56, 2 of 2 | -25.54 / -28.56 |
| 7 | Play, Stop, ring up, click Rusty, Ctrl+S, export | -25.5 / -28.6 | -25.54 / -28.56 | -25.54 / -28.56 |
| 7x | as 7, but Ctrl+S with the plug-in's window in front | -27.1 / -31.8, **not in the file** | -25.54 / -28.56 | -25.54 / -28.56 |
| 8, 8b | Play, Stop, card knob, export | -27.1 / -31.8, **not in the file** | -22.44 / -27.16, 2 of 2 | -22.17 / -26.93 |
| 9 | Play, Stop, card knob, Ctrl+S, export | -27.1 / -31.8, **not in the file** | -22.44 / -27.16 | -22.17 / -26.93 |
| 10 | Play, Stop, card knob, Play 2 s, Stop, export | -22.4 / -27.2 | -22.44 / -27.16 | -22.17 / -26.93 |
| 11 | Play, Stop, ring up, Play 2 s, Stop, export | -25.5 / -28.6 | -25.54 / -28.56 | -25.54 / -28.56 |

Every case of the morning's list now has the change in the file. Case 8 gives what case 10 gives: the file is what Play would have made of the knob. My rig found the same fault on a build of `9a7effa337ec` (cases 6 and 8: -27.09 / -31.80, as case 0), and with a MIDI input connected that old build already had the change in the file (-25.54 / -28.56 and -22.17 / -26.93).

More cases on this build, without a MIDI input unless it says so:

| What was done | Result |
| :-- | :-- |
| Play, Stop, card knob, export. Then Play 2 s, Stop, Ctrl+S, export again. | The two files are the same sample by sample: 661500 samples, largest difference 0. With a MIDI input connected as well. |
| The same with the ring | The same sample by sample, with and without a MIDI input. |
| Play, card knob or ring while it plays, Stop, export | -22.17 / -26.93 and -25.54 / -28.56. With a MIDI input as well. |
| Play, card knob or ring, export while it plays | -22.17 / -26.93 and -25.54 / -28.56 |
| Selected tracks (two stems), nothing turned, then Play, Stop, card knob | KNOB's stem: -27.09 / -31.80, then -22.44 / -27.16. 33.8 s and 38.2 s until "exported 2 file(s)". |
| All stems, Play, Stop, card knob | 17 files after 288 s. KNOB's stem: -22.44 / -27.16. |
| Whole song, nothing turned, then Play, Stop, card knob | Bars 117 to 121 of the file: -27.09 / -31.80, then -22.44 / -27.16. |
| Play, Stop, card knob, then the process of KNOB's TubeEqBtw is halted, export | After 1.3 s the red line "can't export: TubeEqBtw on KNOB did not answer. press play and try again, or turn it off." The export window stays open. The folder is empty, and no hidden folder is left. With a MIDI input connected the same line after 0.3 s. (Words and picture from `5a09700a707f`.) |
| The same, but the halted process is the TubeEqBtw of PLUG-IN, a channel that is not heard | "exported 1 file(s)", -22.44 / -27.16. With a MIDI input connected as well (-22.17 / -26.93). |

Bounce and freeze through the lane's menu "render channel", on a copy of the song with KNOB as first channel, its fader at 100% and a clip at bar 1:

| What was done | Build of `9a7effa` | This build | This build, MIDI input connected |
| :-- | :-- | :-- | :-- |
| Bounce, nothing turned | -22.66 / -27.37 | -22.66 / -27.37 | -22.66 / -27.37 |
| Play, Stop, card knob, bounce | -22.66 / -27.37, **not in the file** | -18.00 / -22.72 | -17.73 / -22.49 |
| Play, Stop, ring up, bounce | not run | -21.10 / -24.12 | not run |
| Freeze, nothing turned | -22.66 / -27.37 | -22.66 / -27.37 | not run |
| Play, Stop, card knob, freeze | -22.66 / -27.37, **not in the file** | -18.00 / -22.72 | -17.73 / -22.49 |

In the whole file the bounce and the freeze gain 4.66 dB from the card knob, and the bounce 1.56 dB from the ring. The export gains 4.65 dB and 1.55 dB from the same two.

By chance the first seven cases also ran on JACK at 48000 Hz, because the rig took over the output Johnny had chosen in his own Rusty at that moment. The outcome was the same (cases 1 to 6 with the change in the file). After that the rig got a fixed copy of the settings.

![The export window stays open and the line at the bottom names the plug-in](export-has-the-set-sound/refused-by-name.png)

The picture is from the running release build: KNOB's TubeEqBtw does not answer, and nothing is exported.

### After the review, 2 January: build `Rusty v0.1.0-dev (5a09700a707f)`

Same rig. "Old" is the reviewed build `44b9056f4cfe`. One run each.

| What was done | Old | This build | This build, MIDI input connected |
| :-- | :-- | :-- | :-- |
| Play, Stop, ring up, Ctrl+Z, export. Then Play, Stop, export again. | -27.09 / -31.80 both, the same sample by sample, with and without a MIDI input | -27.09 / -31.80 both, the same | the same |
| Play, Stop, ring up, Ctrl+Z, bounce / freeze | bounce with a MIDI input: -22.66 / -27.37 | -22.66 / -27.37 both | -22.66 / -27.37 both |
| Play, Stop, ring up, bounce, Play while it renders | with a MIDI input: "the project changed while the track was rendering. render it again.", no file | "bounce added to arrangement", -21.10 / -24.12 | the same |
| Play, Stop, card knob, bounce, Play while it renders | without a MIDI input: the same refusal, no file | added, -18.00 / -22.72 | added, -17.73 / -22.49 |
| Play, Stop, ring up, bounce, Ctrl+S while it renders | not run | not run at the time of this report | added, -21.10 / -24.12 |
| Play, Stop, ring up, freeze, Play while it renders | frozen (review) | frozen, -21.10 / -24.12 | the same |
| Play, Stop, ring up, export, Play while it renders | not run | -25.54 / -28.56 | the same |
| KNOB's TubeEqBtw halted, export | the old words | "can't export: TubeEqBtw on KNOB did not answer. press play and try again, or turn it off." after 1.4 s, folder empty | the same after 0.7 s |
| Card knob or ring, export at once against after Play, Stop, Ctrl+S | the same | the same sample by sample, 661500 samples | the same |

**The undone knob does not show in the app with TubeEqBtw, on the old build either:** there the file already had the sound from before the drag. The fault is proven by the tests with the test plug-in, whose dragged knob leaves only "which knob" in the undo step: on the sources of `824a841` the file has 0.9 instead of 0.2 for one drag undone, stopped, beside the running engine and while playing, for export, bounce and freeze, and a freeze beside the running engine also stored 0.9 in the song (`red/round2-old-head.log`). So the app rows above show no harm done, not the repair.

Tests of this round: 8 of the 31 failed on the sources of `824a841` (23 passed), all 31 pass now (30 without the VST3 way). Each new guard taken out once, and its test failed: he-set-it does not count and any later state follows (`a_bounce_is_refused_when_he_sets_the_plugin_meanwhile`), freeze stores without the rule (`what_was_undone_in_the_window_is_not_in_a_freeze`).

Found beside it and not changed, both older than this item: after one drag in the window, undone, **Ctrl+S takes the undone value back into the song** (0.9, parked and beside the engine; `capture_insert` has only the narrower rule), and a copy of the channel beside the running engine gets it too (B34's part). And with two knobs dragged in the window and the second undone, the first is lost as well, at Play and now in the file alike (old sources: file 0.90, Play 0.20; now both 0.20).

**After the second review:** with the engine running beside the stopped song, as with a MIDI input, a preset chosen after an undone one was missing from export, bounce and freeze, and the freeze lost it from the song. A render now says whether a stream runs, as Delete and Ctrl+S do, and asks a plug-in that has told of something new since the undo (`a_preset_chosen_after_an_undone_one_is_in_every_render`, failed on `284f826` for all three, passes now; 31 tests). This was checked in tests, not in the app. Two things follow. The plug-in that runs still has what was undone, so if only a knob is turned in it after an undone drag, the file has both: measured, heard 0.9, file 0.9, Ctrl+S 0.9. By reading, Rusty with a MIDI input or an open plug-in window starts new plug-ins at Ctrl+Z, and the case does not arise then. With no stream running, a preset chosen after an undone one is still missing from Play and from every render, as on the base. It belongs to the board item for Play.

What a person sees differently from before: nothing, as long as every plug-in answers. The export window, the bounce and the freeze look and behave as they did.

## 3. Verification

The tests were written before the repair. 19 of them ran against `9a7effa337ec` and 15 failed: 13 because the repair was missing, and two (`consolidate_asks_no_plugin` and the CLAP whole way) through a mistake in their own set-up, which was then repaired. Four passed there because they guard what already held (a channel unfrozen sounds like the frozen one, a plug-in that is not heard stops nothing, who is heard, automation wins). Three tests came later (beside the running engine, a preset chosen after knobs, an export behind a Delete that still collects settings), and one is the VST3 way, which needs its fixture. Each guard of the repair was then taken out once, and its test failed:

| Taken out | The test that failed |
| --- | --- |
| The plug-in that went on from another state is not asked | `an_export_after_an_undo_has_the_undone_sound` |
| A fresh plug-in from the state, instead of values into the first block | `a_plugin_that_glides_starts_at_the_turned_knob`, `an_export_has_every_one_of_very_many_values`, `automation_wins_over_a_turned_knob_in_an_export` |
| The capture into the song at Freeze | `a_channel_unfrozen_sounds_like_the_frozen_one` |
| Only channels that are heard | `a_silent_plugin_that_is_not_heard_stops_no_export` |
| An empty answer is no answer | `an_export_with_a_plugin_that_hands_over_nothing_is_refused_by_name` |
| Values the new state already holds are dropped | `an_export_has_a_preset_chosen_after_knobs_in_the_window` |

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| The new tests | `fits.py test -p daw-ui -- export_sound_tests` on `44b9056f4cfe` | 22 passed, 0 failed |
| The VST3 way | `fits.py test … -- a_vst3_knob_is_exported … --ignored` with the fixture bundle and `RUSTY_VST3_TEST_GATE` | Passed on `df6c0f303a81`; runs again with the gates |
| Neighbouring tests | 277 tests of the files this change touches, on `df6c0f303a81` | 277 passed, 0 failed |
| Release build | `fits.py cargo build --locked --release -p daw-ui -p daw-plugin-host` | Passed: `Rusty v0.1.0-dev (44b9056f4cfe)` |
| App | The cases of section 2, on a private display and sound | As written in section 2 |
| Audio output | Nobody listened. Every number comes from the written files. | Not tested by ear |
| Format, source layout, licences, script tests, Clippy with `-D warnings`, `rt_no_alloc`, the whole test run | After this report was committed, on that head | The counts are in the handoff entry (`run/handoffs/B33.md`) and in the result handed to the coordinator, because a report cannot hold the results of a run on its own commit |

## 4. Known issues and limitations

- A change that moves no value and that the plug-in does not report, such as a sample loaded in its open window, made while a bounce or a freeze runs and then stored by Play (or, by reading, Ctrl+S): the render is added with the sound from before the change, without a warning. The song keeps the change. The base refused the render here. By reading, not run: the same holds for a knob turned again while the song stands still, as long as neither Play nor Ctrl+S has stored it, and there the base added the render too.
- With a plug-in that does not answer, the window stands still for up to 1.2 s for each such plug-in before Rusty says so, as at Ctrl+S. Accepted for this item; B01 takes the wait away.
- A plug-in that never answers stops every export, bounce and freeze it is heard in until it is turned off or replaced. The question "export with its earlier settings?" belongs to B01.
- A plug-in with a card knob that is in no state is started twice for each exported file. With stems that is once more per stem, on the window's thread, where all plug-ins of an export already start.
- A plug-in that keeps no state gets the values in silence before the file begins, but one of that kind that glides would still glide at the start.
- Asked although not heard: plug-ins of a muted channel inside a group that sounds, of a muted stem, and of a muted channel with a post-fader send. One of them that does not answer stops the job.
- Freeze still stores the plug-ins' sound in the song while the engine runs, and a freeze that fails afterwards leaves it there, as before.
- As at Play, a knob turned on Rusty's card while stopped wins over a preset chosen after it in the plug-in's window.
- Not part of this item, seen in the app: while the song stands still, the number beside a knob turned on Rusty's card keeps its old value, although the ring moves. After Play it is right.
- Not tested: real VST3 and LV2 plug-ins in the app (the tests use the fixtures), other plug-ins than TubeEqBtw and JellyReverbBtw, a real MIDI keyboard (a stand-in port was used), hearing.

## 5. What remains: next priorities

- P1, B01: the question "export with its earlier settings?" instead of the refusal, and asking without holding the window.
- P1, B38: a preset chosen while the song plays is lost by Record. Nothing here helps with it: `take_plugin_sounds` waits on the window's thread and writes into a copy. Record needs Play's question (`plugins_ready` in `studio_plugin_ask.rs`) before it starts playback again.
- P2, B01 change 4: the plug-ins of an export start on the window's thread, now one more time for a plug-in with a knob that is in no state.
- P2: the number beside a card knob while the song stands still.

## 6. Git state and deliverables

- Checkout `~/checkouts/b33-export-sound`, branch `claude/b33-export-has-the-set-sound`, base `9a7effa337ec`, `origin/main` `0e4c64500ca7` merged in without a conflict.
- Commits: `66d0ee3`, `e907a35`, merge `6cff6d1`, `df6c0f3`, `9a937f1`, `44b9056`, and the commit that adds this report.
- 15 files changed against `0e4c64500ca7` before this report: 1121 lines added, 69 removed. New files: `studio_export_sound.rs` and `studio_export_sound_tests.rs`.
- Nothing is pushed, merged or installed. That is the coordinator's.
- No new field in `Studio`, no further place that marks the song as changed, `capture_live_plugin_states` is unchanged, and the song's file format is unchanged: old songs open as before.
- Measured beside the work, on the installed version: a saved song does keep a knob turned on Rusty's card while stopped (Ctrl+S 2 of 2, Save As 2 of 2, the autosave after a kill 3 of 3). So the song file needed no repair.

## 7. Next-agent handoff

- Read `~/Desktop/Rusty-Launch-Reset/run/handoffs/B33.md` first. Evidence lies in `~/.local/state/rusty-launch-run/b33-20270101/`: `red/` (tests failing on the base and with a guard taken out), `green/`, `gates/`, and `w/` with the rig, the app results (`*.json`) and the pictures.
- `studio_export_sound.rs` is the only place where a render learns what the plug-ins sound like. A new kind of render calls `take_plugin_sounds` with the channels from `sounding_channels` before it makes any file.
- B17 and B07 change `studio_export_dialog.rs` after this. The two lines that matter there: the job's `project` is the copy that `take_plugin_sounds` filled, and it is made before the hidden folder.
- The rig asks `tools/his-rusty.sh` before every start and once a second while a run lives, and ends the app, the sound servers and the display when Johnny opens his own Rusty.
