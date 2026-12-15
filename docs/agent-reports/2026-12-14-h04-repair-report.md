# H04 · piano-roll review repairs · 14 December 2026

OpenCode, GPT-6.3 Astra High. Local implementation, pending independent H04R.
Evidence directory `E` = `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/ui-hardening-2026-12-14/evidence/H04-repair`.
The post-commit record is `E/REVIEW.md` and the dated H04 Resume; use their tested SHA and logs for qualification.

## 1. What I implemented

- `crates/daw-ui/src/studio.rs`: expose the actual frame shortcut dispatcher to tests. Drop old note clipboard, selection and insertion state on project replacement.
- `crates/daw-ui/src/studio_piano_tools.rs`, `studio_views.rs`: restrict note commands to the visible editable roll. Consume focused MIDI clipboard gestures in Steps and Session Envelopes before the whole-clip fallback. Restore Ctrl/Cmd+Left/Right octave moves. Preflight every owner for paste collisions. Preserve the pasted band, growing touched clips through the last note or trailing rest, whichever ends later.
- `crates/daw-ui/src/studio_piano.rs`: use the same active-clip placement calculation for drawing and the ruler. Invalid clicks clear the insertion target.
- `crates/daw-ui/src/studio_history.rs`, `studio_clip_management.rs` (test literal): snapshot the musical span with the note IDs; restore only a valid selection. Clipboard and insertion remain outside undo and the project format.
- `AGENTS.md`, `docs/FEATURE_MATRIX.md` and this report: handoff and product behavior.

## 2. Current state and real screenshots

Dense editor: cobalt outline and flag encode the band and insertion time; ember follows selected notes. No new animation. The original screenshots and their base-revision banners do not qualify this repair. See `E/REVIEW.md` for the post-commit capture index, reference comparison, rubric and any missing states.

## 3. Verification

`$HOME/Desktop/Rustie-launch-plan/rusty-cargo +1.97.0 test --locked -p daw-ui piano_tool_tests`: 20 passed / 5 failed with the new probes before repair (`E/red.log`, `E/routing-red.log`). Steps lost the parent clip; Envelopes left only tick 4800. Re-copy derived [7920,10800); Ctrl+Left left pitches unchanged. After targeting the settled ruler the off-grid probe showed 0 instead of 960 (`E/routing.log`, 23 passed / 2 failed). All five passed after repair (`E/focused.log`, 25 passed). Follow-up tests cover scrolling, second-owner collision and Steps round trip. `E/check.sh` records the SHA, tree, dirty paths, command, status and time with each candidate check. Audio hardware and listening are outside this editor check.

## 4. Known issues and limitations

The raw Ctrl+X regression exercises egui input, not a claim that winit delivered a raw key on Linux. Native note copy still places a text marker on the system clipboard. Only the note data and clip duration persist across a project load. The old four automation failures require an environment-specific comparison. H06/350 owns the separate sequencer entry.

## 5. Next priorities

P0: fresh H04R on the tested commit, especially hidden selections, multi-owner rejection and the re-copy after cut/undo. P1: requalify any later integration with main. Owner acceptance remains separate.

## 6. Git and files

`codex/ui-hardening-night` in `/home/johnny/.codex/worktrees/ui-hardening-night/Rustie`, repair parent `23415e4776957fb620bd8ccb0ec0da59ca4e2579`, original base `e2a319e6f3abe67a5d9a22250f19c9a19d3fc388`. Local scoped commit only. No push, PR, merge or installation. Evidence stays in `E`.

## 7. Next agent

Read the H04 Resume and the fresh verdict for this candidate. Compare the repair against its parent and all of H04 against its original base. Verify the SHA and tree before using the logs. Select [0,3840), paste at 7680, cut/undo, re-copy at 11520 and expect 11760/12480/14400. Check that automation Delete deletes points not notes; Settings/Devices do not fall through via raw Cut/Delete or modified Delete; recorded Session captures are read-only; FOLD hides notes from copy/cut; additive selection preserves rests. Return the verdict to Johnny.

### Second review repair (14 December 2026)

The fresh independent H04R at `187d17456d41` requested changes: automation Delete could remove notes; raw Cut/Delete with Settings/Devices open or Shift+Backspace could remove the parent clip; captured Session `session_capture` MIDI was editable; FOLD left hidden notes in the selection; additive band selection lost retained rests. The next candidate fixed these in `studio.rs`, `studio_piano.rs` and `studio_piano_tools.rs`, with six new focused tests (31 total). Logs: `evidence/H04-repair/red2.log` (7 failed before fixes including the updated additive case) and `green3.log` (31 passed).

A further fresh H04R at `9d976a71785d` requested changes for five more cases: clicking Settings/Devices can clear focus and still reach whole-clip Delete/Cut; Edit-menu copy/paste notes did not restore keyboard ownership; repeated Delete in Automation focus could delete the selected clip; additive individual-note Ctrl-click lost the retained rest span; velocity-menu Select All kept an obsolete band span. The next candidate fixed these in `studio.rs`, `studio_piano.rs`, `studio_piano_tools.rs`, `studio_views.rs`, `studio_midi_lanes.rs` and `studio_channel_clipboard.rs`, with four more tests (35 total), and passed exact-head gates. A fourth independent H04R returned changes at `39e09e4`: Edit-menu Undo/Redo restored selected notes without note key ownership; edge-crossing additive toggles moved the phrase boundary; time nudge did not translate the band. The next candidate fixed these in `studio_history.rs`, `studio_midi_lanes.rs` and `studio_piano_tools.rs` (38 tests) and passed exact-head gates. A fifth H04R returned changes at `38311b0`: Redo of a note cut restored an empty selection without note key ownership; Channel focus fell through Delete to the clip; a floating History row over the editor could replace Automation/Channel focus with Clips; leftward nudge clamped independently and lost leading rests; adding a separate note outside the band left an obsolete span. The next candidate fixed these in `studio.rs`, `studio_history.rs`, `studio_midi_lanes.rs`, `studio_piano.rs` and `studio_piano_tools.rs` (41 tests) and passed exact-head gates. A sixth H04R at `89f20a2` requested changes: direct CHANNEL tab/Shift+Tab did not take Channel ownership; velocity-menu Select All and History-window chrome lost note ownership; pitch-only Invert/Transpose discarded retained phrase rests; Arrangement clip undo was misclassified as note-owned. The current candidate fixes these in `studio.rs`, `studio_clip_management.rs`, `studio_editing.rs`, `studio_history.rs`, `studio_midi_lanes.rs`, `studio_piano.rs`, `studio_piano_tools.rs`, `studio_session.rs` and `studio_views.rs` with a persistent note-ownership state in history and four new/updated dispatcher-level regression tests (45 total). Focused run `green10.log` passed 45/45. Fresh full exact-head gates and independent review remain pending before push, merge or install.
