# Brief 420 — MIDI clock and live key pressure, December 12

## 1. Implementation

MIDI clock output runs on a destination worker. It derives 24 deadlines per quarter from the project tempo map, applies a signed per-port offset and resynchronizes using a representable song position after seeks or missed clocks. Input follows the selected port and handles Start, Continue, Stop and song position. The new shared transport updates Arrangement note schedules and Session clocks during playback. Active MIDI and audio take placement uses the projected tempo map. Key pressure follows its held note to the native graph and the CLAP or VST3 worker.

## 2. Current state and screenshots

The compiled UI at 74f43f2 opened Settings → Devices under Xvfb. The local launch pack holds the capture at `evidence/420-clock-sync/devices.png`. A private ALSA sequencer destination received Start, 12 pulses and Stop. Hardware listening and phone sync remain open.

## 3. Verification

Run the following with toolchain 1.97.0 and the plan's locked Cargo wrapper. Use Xvfb and RUST_MIN_STACK=8388608 for daw-ui.

| Command or fixture | Observed |
|---|---|
| `cargo test --locked -p daw-engine --test midi_clock` | Four passed at 80c824a. Absolute deadlines met the 0.5 ms offline bound across three rates and signed offsets. Input followed three synthetic tempi within 0.1 BPM. |
| `cargo test -p daw-engine --release --locked --test rt_no_alloc external_clock_changes_arrangement_and_session_without_interrupting_a_take` | Passed in both views. The capture kept its exact length and the scheduled note onset moved. |
| `cargo test --locked -p daw-ui held_midi_note_and_audio_take_span_a_tempo_change_without_modifying_the_saved_map` | Passed. Saved project bytes matched across the change. |
| `cargo test --locked -p daw-ui midi_clock_out::` | Two passed, one opt-in ALSA test ignored on c2eba32. That virtual-port test passed separately on the earlier slice. |
| Worker and routing fixtures | Key-target isolation and CLAP/VST3 event construction passed. The earlier full release allocator suite passed 70 with one ignored before the shared transport extension. |
| Format, compliance, notices and Python | Format, SPDX/provenance and notice checks passed after the lint correction. Python suite passed 25. |

The initial final Clippy run identified nested offset-control conditions. Commit 37dd813 applies its suggested correction. See the draft PR checks and the numbered handoff for final qualification results.

## 4. Known limitations

Clock timing on a physical destination, streamed/warped Arrangement material during tempo changes, and loop/punch crossings still need qualification. Full MPE includes channel-and-note pitch, pressure and CC74 capture, replay, export and receiving instruments. The present fixtures cover live key pressure and packet construction. Link inclusion and its pinned dependency closure await owner approval.

## 5. Next priorities

Qualify the remaining clock paths and resolve any exact-head CI findings. Implement note-attached curves after the saved shape is approved. Exercise two local Link peers after the dependency decision. Owner checks 4 and 5 cover phone sync and a hardware clock destination.

## 6. Git and evidence

Draft PR #150 uses branch `codex/420-clock-sync-mpe` from fdd1bc1. The source through 37dd813 is scoped to the engine, plug-in host and UI. Use `git diff --name-only fdd1bc1..37dd813` for the file manifest. The launch pack retains fixture logs, a screenshot, the Link license investigation and the transport/expression design. The installed pair at preflight was fdd1bc1.

## 7. Resume handoff

Read the December 12 checkpoints in the numbered 420 manual-launch handoff. Use the existing brief420 checkout and PR. Check storage before builds. The second lane is reserved for 250. Independent exact-head review requires a free lane and Johnny's reviewer selection. The coordinator remains paused.
