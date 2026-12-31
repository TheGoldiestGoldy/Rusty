# Rustie Agent Report: 31 December 2026 / A whole-song export keeps the ending

> **Status:** Implemented. Listening by the owner is open.
> **Workspace:** `~/checkouts/n1-export`
> **Agent and date:** N1 writer, 31 December 2026 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Default | `studio_export_dialog.rs` | A whole-song export renders until the sound is below −80 dBFS, plus 100 ms. With normalizing on, 80 dB below the loudest sample of that file. The existing limit stays: 10 s after the song, or the tail that devices declare. | Working |
| Deliberate off | `studio_settings.rs` | The box is saved as `export-ending` beside the other settings. A missing or damaged file means on. | Working |
| Warning | `studio_export_dialog.rs` | Each render listens 10 s past its limit without writing. Sound there means that the limit cut it off. The export window then names up to three files and counts the rest; the status line says it too. | Working |
| Stems | `studio_export_formats.rs` | A stem whose own limit came sooner is silent up to the shared end. Before, the job stopped with "short pcm input". | Working |
| Box | `studio_export_dialog.rs` | The box reads "keep the ending until it is silent (max 10 s, more if a device needs it)", with the part in brackets on a line of its own. Round two showed the song's own limit there. Round three took that out: see "The limit in the box" below. | Working |
| Free space | `studio_export_formats.rs` | One check before the first render, on the render thread. It counts the first render at its own limit, the others at 10 s, and what is deleted before the last file is written. The refusal says "needs at least", because that sum is the least an export can need. | Working |
| Disk use | `studio_export_formats.rs` | A converted render is deleted as soon as its file is encoded. A disk that fills up later gives a plain message. | Working |
| Loop and range | `studio_export_dialog.rs` | Exact as before. Their box now shows off instead of a grey tick. | Working |
| Cue test | `studio_factory_tests.rs` | Its fixture names the old tail explicitly. Its assertions are unchanged. | Working |

`Studio` gained no field. Bounce, freeze, the mastering scan and MIDI export use other code and did not change.

## 2. Current state and real screenshots

From release builds on a private display, in `~/.local/state/rusty-launch-run/n1-20261231/evidence/`: `new/` for the first round (`898e4fd07264`), `round2/` for the final code.

Design rubric for the two export windows, applicable rows only: live readout 2, shallow navigation 2, at rest 2, no fuzz 2, palette 2, type and copy 1 (the box needs more than one word). 11 of 12.

## 3. Verification

Measured in the running app, decoded from the WAVs it wrote. The four-bar song is 384,000 frames at 48 kHz.

| Check | Before | Now |
| --- | --- | --- |
| Four bars, default | 408,000 frames | 670,877, byte-identical to the old build's file with its box ticked |
| Four bars, box off | 408,000 | 408,000, byte-identical |
| Save, quit, reopen | choice forgotten | still off; both files byte-identical again |
| Dry stem beside an automated LDR-3 | no files when ticked | both 2,080,252 frames |
| Delay with 95 % feedback | cut without a word when ticked | 864,000 frames and a warning |
| One-bar delay, limit in the quiet between echoes | nothing said | 586,278 frames and a warning |
| Loop bracket / clip range | 96,000 / 192,000 | same, byte-identical |
| Folder with 6 MB free, export of 0.08 GB | rendered until the disk was full | refused before writing, other file unchanged |

Ten stems of a four-minute song and the other round-two measurements in the app are in `accept2.jsonl` beside the pictures.

**Tests before the change.** Round one: nine of ten new tests failed. One of them, on cancel and a full disk, failed through a mistake in the test. Round two, after the review: six failed on the old code (stems on a disk of exactly the right size, one long LDR-3 first, normalizing, the shown limit, the names in the warning, the full-disk message). The tests for padded 16 and 24 bit, FLAC and MP3 stems and for a settings folder that cannot be written passed at once and guard what works.

Round three, after the second review: one new test, `the_window_builds_no_graph_and_waits_for_no_loader`, failed on the old code with "the window waited for the loader" (`round3/before-fix.log` in the evidence folder). `the_box_shows_the_limit_of_this_song` went with the feature it tested.

**The limit in the box.** Round two worked out the song's own limit when the window opened and after each edit, by building the song's graph without clips on the interface thread. That build waited for samples that were still loading and read a custom response file of a convolution reverb. Both break the rule that the interface thread never waits, so the window now builds nothing. One such build, mean of ten at 48 kHz in an optimized test build (`check/timing-release.log`; the test is `check/timing-test.diff`, the unoptimized numbers `check/timing.log`):

| Song | One build |
| --- | --- |
| Demo song, no reverb | 0.025 ms |
| One convolution hall at its longest | 7.4 ms |
| 27 tracks, 24 plate halls, one convolution hall | 16.8 ms |
| The same with five convolution halls | 65 ms |
| One convolution reverb with the longest custom response allowed (1,536,000 frames at 192 kHz) | 54 ms |

The build that each edit already runs on the interface thread while Rusty plays (`studio_live_edit.rs:273`, `studio.rs:3363`) took the same time in the same songs: 57 ms and 53 ms in the last two rows. That is board item B15: work out a reverb's length without preparing it. With it the box can show the song's own limit again.

The gates run on the final commit. Their counts are in the handoff `N1.md`, because they come after this report.

**Audio output:** nobody has listened yet. The null output of the private sound server does not show how it sounds. **Plug-ins:** not tested in the app.

## 4. Known issues and limitations

- An echo that returns more than 10 s after the limit goes unnoticed.
- A stem that reaches its own limit while still sounding is cut there, even if the shared file is longer. The warning names it.
- Each file renders up to 20 s more. The four-bar song took 0.2 s. With slow plug-ins this is not measured.
- Stems are staged together, 8 bytes per frame each. The free-space check counts the least an export can need, so it never refuses one that fits. It cannot foresee the length of the ending, the size of FLAC and MP3 files, or a further stem with a limit above 10 s. Then the disk can still fill up; the export stops and removes its files.
- The box does not show this song's own limit, only the rule. The limit itself is unchanged and the warning after an export names what it cut off. The number comes back with B15.
- Songs that end in a bounced track include the bounce's own silence, as before.

## 5. What remains: next priorities

- P1: the owner listens to the last echo of a song he exported.
- P2: board item B07: bounce and freeze, folders without hard links, the rate before the first Play and leftovers of a killed export.
- P2: board item B15: a reverb's length without preparing it, for the limit in the box and for the build that every edit runs.

## 6. Git state and deliverables

- Branch `claude/n1-keep-the-ending`, based on main `77640e518aebb311a532862773575e917a1d5b61`. The head is in the handoff.
- Committed: yes. Pushed: no, waiting for the review.
- Secret and privacy check: read the diff; it holds no private data.

## 7. Next-agent handoff

Start with `launch_export_output` in `studio_export_dialog.rs`. The measurements can be repeated with `accept.py` in the evidence folder.
