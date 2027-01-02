# Rustie Agent Report: 2027-01-02 / a cut-off audio take comes back

> **Status:** Partial. The first of three changes of B21, written by reading. Nothing was compiled, tested or run: no build is possible on this computer today.
> **Workspace:** `~/checkouts/b21-cut-off-takes`
> **Agent and date:** TakeWriter, 2027-01-02

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Placement | `studio_take_placement.rs` | One function places a take at Stop and at the next start | Earlier session tested it |
| Recovery window, locks | `studio_persistence.rs` | Read-only keeps the offer, no empty rows, newest session first, stale locks | Earlier session tested it |
| Note of a running take | `studio_take_notes.rs`, `studio_recovery.rs`, `studio_saving.rs` | Note on its own thread, autosave to start from, removed once a file holds the take | Not tested |
| Next start | `studio_take_rescue.rs` | Checks, repairs, renames and writes one more autosave; says what came back or why not | Not tested |

## 2. Current state and real screenshots

No captures: the app was not built.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `rustfmt --edition 2024` on the touched files | Passed |
| Source layout | `python3 scripts/check-source-layout.py` | Passed |
| Licences | `python3 scripts/check-license-compliance.py` | Passed |
| Rust tests, Clippy, rt_no_alloc, script tests | | Not run |
| App launch/UI, audio | | Not tested |

## 4. Known issues and limitations

- Loop and slot takes are named, not placed; the sound is not flushed before a song names a take (second change). MIDI takes are not noted (third change).
- A real power cut, native PipeWire takes and a moved home folder are not covered by any test. Up to 10 s of sound can be missing when the disk stood still.
- The input a track was recorded from is taken from the autosave, not from the note.

## 5. What remains: next priorities

P0: build and run the tests, Clippy, `rt_no_alloc`. P0: kill the app in the rows "recording", "take being written out", "finished take" and "second window opens while the first records", also during the start that rescues, and compare the clip with a normal Stop sample by sample. P1: the second and third change.

## 6. Git state and deliverables

- Branch: `claude/b21-cut-off-audio-takes`. Committed: yes. Pushed: no.

## 7. Next-agent handoff

See the launch run's `handoffs/B21.md`.
