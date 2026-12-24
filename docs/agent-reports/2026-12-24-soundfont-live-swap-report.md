# Rustie Agent Report: 2026-12-24 / SoundFont notes across live edits

> **Status:** Partial. One cut-off case is fixed; others are listed below.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/live-tails`
> **Agent and date:** Claude writer, 2026-12-24

## 1. What I implemented

The engine already carried native voices, built-in effect tails and route delays across a live swap. A SoundFont instrument track always had `STATE_KEY_NEVER`, so every edit cut its notes. It now has a key from bank, preset, tone, bend range and MIDI effects. At adoption the running synth takes the new synth's handle ring ends, so the interface can still change its preset. A synth starts fresh if a controller or bend differs from its built value, after a program change, or if its handle replaced it (applied or still queued), so a deleted lane cannot stick and an undone preset change does not keep sounding. An independent review of 5e5008c found that Play and seek rest controllers disabled the carry-over, and that undo kept a replaced preset; both are fixed, with tests seen failing first.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Engine | `crates/daw-engine/src/instruments.rs`, `graph.rs` | handle hand-over, moved-controller guard | Working in tests |
| Interface | `crates/daw-ui/src/studio_live_params.rs`, `studio_instrument_sources.rs`, `studio.rs` | SoundFont state key | Working in tests |
| Tests | `studio_instrument_source_isolation_tests.rs`, `rt_no_alloc.rs` | new cases | Passed |
| Docs | `CHANGELOG.md`, `docs/KNOWN_LIMITATIONS.md` | corrected the live-edit text | Done |

The guard also applies to SoundFonts in instrument racks, which already carried over, so a rack SoundFont with a moved controller now starts fresh.

## 2. Current state and real screenshots

No interface change. Evidence is offline rendering in tests.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | `test-local.py -p daw-ui` with `instrument_source_isolation`, `studio_device_rack`, `soundfont`; `-p daw-engine -- swap` | 11, 12, 10 and 26 passed; 0 failed |
| Clippy | `-p daw-engine -p daw-ui --all-targets --locked -- -D warnings` | Passed |
| Release | `cargo build --release -p daw-ui` | Not run |
| App launch/UI | none | Not tested |
| Audio output | none | Not tested |
| Regression | `rt_no_alloc` release | 91 passed, 1 ignored |

Before the fixes, the held-note, preset-handle, after-Play (flat and rack) and undo (drained and queued) tests failed.

## 4. Known issues and limitations

- A SoundFont track with controller lanes, pedal or wheel movement still cuts on edit. Carrying it needs the synth's controllers reset to the new schedule, and `rustysynth` reset would also drop the build tone.
- A Drum Rack with separate pad outputs still starts fresh. Read from `can_inherit_source`; not reproduced.
- Session edits and recording restart playback. An edit while stopped replaces the graph without carrying tails. Not changed.

## 5. What remains: next priorities

P1: carry pad-output Drum Racks. P2: reset controllers safely so lanes and pedals also carry. P2: listen on real hardware with a General MIDI bank.

## 6. Git state and deliverables

- Branch: `claude/live-tails`; HEAD is the draft PR head.
- Committed: Yes. Pushed: Yes.
- No new artifacts.
- Secret/privacy checks: diff read; no secrets or private paths beyond the worktree path.

## 7. Next-agent handoff

Start at `AudioGraph::adopt_state_from` and `can_inherit_source` in `graph.rs`.
