# Rustie Agent Report: 2026-12-14 / H04 piano roll phrase editing

> **Status:** Implemented and locally tested; independent review pending. Selected notes now transpose, copy, cut and paste with rests, and the paste line is real.
> **Workspace:** `/home/johnny/.codex/worktrees/ui-hardening-night/Rustie` (isolated H-series checkout, branch `codex/ui-hardening-night`)
> **Agent and date:** OpenCode, deepseek-v4.1-flash; 14 December 2026, Lisbon (WET)

## 1. What I implemented

One owner now handles note focus, commands and undo inside the piano roll. The recorded H01 failures
(plain ↑/↓ did nothing and ↓ moved the whole clip to another track; Ctrl+X removed the clip; Ctrl+C +
ruler click + Ctrl+V added no notes) are repaired through real pointer and keyboard input.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Transpose | `crates/daw-ui/src/studio_piano_tools.rs` | Plain ↑/↓ move the selection ±1 semitone; Ctrl/Cmd+↑/↓ ±12. Alt arrows keep the old time nudge; Shift still gives its one-tick fine step. Out-of-range moves are rejected as a group with a visible reason and no partial write. | Working |
| Selection span | `crates/daw-ui/src/studio_piano.rs`, `studio_piano_tools.rs` | A box drag retains its musical bounds (snapped outward when SNAP is on), independent of note IDs. Click/select-all/delete fall back to the selected notes' extent. A cobalt outline marks the span. | Working |
| Copy / cut / paste | `studio_piano_tools.rs` | Copy is a value snapshot: offsets from the span's left edge, full span including leading/internal/trailing rests, pitch, length, velocity, mute, and each source clip. Cut copies then removes only selected notes. Paste inserts once at the paste line through one undo step. Ambiguous destinations are rejected whole. | Working |
| Paste line | `studio_piano.rs`, `studio.rs` | A click on the pinned ruler sets a persistent cobalt paste line (never draws a note), distinct from the ember animated playhead. | Working |
| Clipboard owner | `studio.rs`, `studio_piano_tools.rs` | Ctrl+C/X/V are consumed by the roll whenever it owns the keys, including an empty note selection, so they never cut the clip or channel. Native `Event::Copy/Cut/Paste` win over key events to avoid double execution. A focused text field, the channel focus and a live automation-point selection keep their own copy/paste. | Working |
| Edit menu | `crates/daw-ui/src/studio_views.rs` | `copy notes`, `cut notes`, `paste notes` call the same three commands; the top-bar action match moved into `menu_action` so it is testable. | Working |
| Tests | `studio_piano_tools.rs` | 11 new tests, including the two named multi-owner tests, a real pointer-drag + keyboard sequence, the exit-evidence phrase, native/key clipboard de-duplication, text/automation/channel separation, frozen clips, multi-clip paste, edge-crossing notes and the drum-rack step view. | Working |

## 2. Current state and real screenshots

Captured from the release binary (`daw-ui v0.1.0-dev · e2a319e`, private Xvfb :184, private Pulse null
sink) on a single-track copy of H01's `arrows.rusty` (`solo.rusty`, 960 PPQ, notes at 240/960/2880 plus a
neighbour at 4800):

- `.../ui-hardening-2026-12-14/evidence/H04/before-copy-band.png` — three notes selected, status
  `copied 3 notes over 3840 ticks`. Cobalt span outline, ember notes.
- `.../evidence/H04/paste-line-7680.png` — cobalt paste line at bar 03, status `paste line at tick 7680`.
- `.../evidence/H04/pasted.png` — `07 NOTES`, status `pasted 3 notes over 3840 ticks at tick 7680`.
- `.../evidence/H04/cut.png` — Ctrl+X removes exactly the pasted notes (`04 NOTES`), clip intact.
- `.../evidence/H04/undo.png` — Ctrl+Z restores them (`07 NOTES`).
- `.../evidence/H04/reopened.png` — fresh launch on the saved file shows `07 NOTES`.
- `.../evidence/H04/session-after-paste.rusty` — saved project used for the reopen.

Saved JSON after the GUI run (start, pitch, duration, velocity):
`(240,62,240,78) (960,64,240,88) (2880,66,240,98) (4800,69,240,60) (7920,62,240,78) (8640,64,240,88) (10560,66,240,98)`.
`--check-project` reported `Review project valid: 1 tracks, 1 Arrangement clips, 2 Session slots`.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `"$PLAN/rusty-cargo" +1.97.0 fmt --all -- --check` | Passed |
| Clippy | `"$PLAN/rusty-cargo" +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Focused tests | `... test --locked -p daw-ui piano_tool_tests` | 21 passed, 0 failed (includes `piano_keys_keep_relative_timing_and_route_to_both_owners`, `each_piano_transform_is_one_undo_across_owners`) |
| Released workspace suite | `... test --workspace --locked` | 665 passed, 4 failed, 34 ignored in `daw-ui`; every other crate green |
| Same 4 failures on untouched base | `git worktree add --detach /tmp/opencode/h04-base e2a319e`; `... test -p daw-ui` | **Same 4 automation tests fail on e2a319e** (654 passed, 4 failed, 34 ignored): `automation_gesture_tests::{a_second_knob_finishes_the_first_gesture, gesture_latch_stops_at_transport_stop, latch_second_knob_is_a_separate_undo_step}` and `automation_and_loop_tests::mixer_updates_restore_disabled_lanes_and_leave_active_lanes_in_control`. Pre-existing, not H04. With a live Pulse server the same base binary aborts with a stack overflow in that module, so the failures are environment/audio-driver dependent. |
| RT allocation guard | `... test -p daw-engine --release --locked --test rt_no_alloc` | 75 passed, 1 ignored |
| Scripts | `python3 -m unittest discover -s scripts/tests -v` | 25 tests OK |
| Licensing / notices | `scripts/check-license-compliance.py`, `scripts/generate-third-party-notices.py --check` | Both passed |
| Diff hygiene | `git diff --check` | Clean |
| Release build | `... build --release --locked -p daw-ui` | Passed |
| Real GUI | xdotool drag/copy/ruler-click/paste/cut/undo/save/reopen on the release binary | Verified as listed above |
| Audio | not applicable (editing only); no listening claim | Not tested |

## 4. Known issues and limitations

- **Clipboard marker.** egui-winit only forwards Ctrl+V when the system clipboard holds text, and it
  swallows the `Key::V` event. A note copy therefore writes a short text marker
  (`rusty notes · N · S ticks`) to the system clipboard so Paste is delivered; pasting into a text field
  inserts that marker. The app-internal note snapshot never leaves memory and is not saved.
- **Same gating affects the existing clip/channel clipboard.** Keyboard Ctrl+C/V for clips still never
  fires in the real app (native events are ignored by `edit_shortcut`); only the Edit menu works. Out of
  H04 scope; H04's roll now handles the native events itself and is unaffected.
- **Focus after the menus.** Keyboard cut/paste require the grid to own the keys (pointer over the editor
  or clicked last). After using the top-bar File menu the pointer is away, so the Edit menu entries must
  be used or the grid clicked first. The menu entries always work.
- **Span from a click selection.** A box drag keeps its rest span; a per-note selection uses the notes'
  extent, so a copy after Ctrl+A has no leading rest. Undo restores the note selection but not a
  previous band span.
- **Paste collisions.** A paste that would land on an existing (start, pitch) is rejected whole with a
  visible reason rather than merged or truncated.
- **Shift+arrows still fall through** to clip movement when the roll owns the keys; only plain and
  Ctrl/Cmd arrows were assigned.
- **Drum Rack step view** declines the note clipboard (the step editor owns the keys); the piano roll on
  the same clip cuts notes normally.
- The GUI run used a synthetic fixture and Xvfb; nothing was installed or played through hardware.

## 5. What remains: next priorities

1. **H04R independent review** at the tested candidate below. Questions: can a paste duplicate a note,
   lose a rest, truncate an edge-crossing note, corrupt multi-clip timing, or split one action into two
   undo steps? Does an empty roll selection ever reach the clip/channel cut?
2. After review: decide whether the system-clipboard marker is acceptable product behaviour or whether
   the clipboard should carry a richer payload (owner decision).
3. Optional follow-up (not assigned): route the native
   `Event::Copy/Cut/Paste` events into the clip/channel clipboard too, so keyboard clip copy works.
4. H04/H06: the Drum Sequencer entry remains owned by H06/350; this pass only proved the step view does
   not steal note shortcuts.

## 6. Git state and deliverables

- Branch and HEAD: `codex/ui-hardening-night` from verified `origin/main` `e2a319e6f3abe67a5d9a22250f19c9a19d3fc388` (tree `e89807a920975d0dd59e3a0fcd433c7d0da4e22b`). Tested candidate commit: see section 7.
- Committed: Yes (local, scoped). Pushed: **No**. PR: **none**. Merged/installed: **No**.
- Changed files: `crates/daw-ui/src/studio.rs`, `studio_piano.rs`, `studio_piano_tools.rs`, `studio_views.rs`, `studio_midi_lanes.rs`; this report.
- Evidence: `final-optimized-manual-launch-2026-12-10/ui-hardening-2026-12-14/evidence/H04/` (6 captures, fixture, base/focused logs).
- Secret/privacy check: no host paths, credentials or personal media in the captures beyond `/tmp/opencode` fixture paths.
- Storage: 42.64 GB before, 42.65 GB after the run; shared locked target; no cleanup performed. The temporary baseline worktree at `/tmp/opencode/h04-base` (~64 MB) was removed after use.

## 7. Next-agent handoff

Read `AGENTS.md`, this report and the H04 Resume handoff. The candidate is the commit appended to
`ui-hardening-2026-12-14/agents/H04-piano.md`. Reproduce with `piano_tool_tests`; the GUI sequence is in
`evidence/H04` and uses the note geometry described in section 2. Do not touch `studio_piano*` while
another writer holds the piano roll; H06/350 own the Drum Sequencer entry and 260-2C owns quantize.
