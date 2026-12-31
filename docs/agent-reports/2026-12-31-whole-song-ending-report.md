# Rustie Agent Report: 31 December 2026 / A whole-song export keeps the ending

> **Status:** Implemented. Listening by the owner is open.
> **Workspace:** `~/checkouts/n1-export`
> **Agent and date:** N1 writer, 31 December 2026 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Default | `studio_export_dialog.rs` | A whole-song export renders until the sound is below −80 dBFS, plus 100 ms. The existing limit stays: 10 s after the song, or the tail that devices declare. | Working |
| Deliberate off | `studio_settings.rs` | The box is saved as `export-ending` beside the other settings. A missing or damaged file means on. | Working |
| Warning | `studio_export_dialog.rs` | Each render listens 10 s past its limit without writing. Sound there means that the limit cut it off. The export window and the status line then say so. | Working |
| Stems | `studio_export_formats.rs` | A stem whose own limit came sooner is silent up to the shared end. Before, the job stopped with "short pcm input". | Working |
| Free space | `studio_export_formats.rs` | The render thread compares the free space with the least the export needs, before it writes. | Working |
| Loop and range | `studio_export_dialog.rs` | Exact as before. Their box now shows off instead of a grey tick. | Working |
| Cue test | `studio_factory_tests.rs` | Its fixture names the old tail explicitly. Its assertions are unchanged. | Working |

`Studio` gained no field. Bounce, freeze, the mastering scan and MIDI export use other code and did not change.

## 2. Current state and real screenshots

From the release build of `898e4fd07264` on a private display, in `~/.local/state/rusty-launch-run/n1-20261231/evidence/new/`: `sheet-default.png`, `sheet-loop.png`, `off-remembered.png`, `warning.png`, `warning-quiet.png`, `ladder-stems.png`, `no-space.png`.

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

Nine of the ten new tests in `studio_export_dialog_tests.rs` failed before the change. The tenth, exact ranges, passed. The failure of the cancel and full-disk test was a mistake in the test, since corrected: that behaviour was right before. It covers cancel, `/dev/full` while rendering and while encoding, and a file of the same name that appears meanwhile.

The gates run on the final commit. Their counts are in the handoff `N1.md`, because they come after this report.

**Audio output:** nobody has listened yet. The null output of the private sound server does not show how it sounds. **Plug-ins:** not tested in the app.

## 4. Known issues and limitations

- An echo that returns more than 10 s after the limit goes unnoticed.
- A stem that reaches its own limit while still sounding is cut there, even if the shared file is longer. The warning names it.
- Each file renders up to 20 s more. The four-bar song took 0.2 s. With slow plug-ins this is not measured.
- Stems are staged together, 8 bytes per frame each. The free-space check counts this. It cannot foresee the size of FLAC and MP3 files or the length of the ending.
- Songs that end in a bounced track include the bounce's own silence, as before.

## 5. What remains: next priorities

- P1: the owner listens to the last echo of a song he exported.
- P2: board item B07: bounce and freeze, folders without hard links, the rate before the first Play and leftovers of a killed export.

## 6. Git state and deliverables

- Branch `claude/n1-keep-the-ending`, based on `a0dfb89be8c65221d7551a529958fb75db9767c9` (Queue 01 on main). The head is in the handoff.
- Committed: yes. Pushed: no, waiting for the review.
- Secret and privacy check: read the diff; it holds no private data.

## 7. Next-agent handoff

Start with `launch_export_output` in `studio_export_dialog.rs`. The measurements can be repeated with `accept.py` in the evidence folder. Merge after Queue 01.
