# Launch 14 · Piano Roll and MIDI editing

Implementation is ready for independent review. The previous checkpoint `25d302a` provided pure note tools and an initial menu. The later OpenCode continuation left an unfinished clip-aware canvas and command layer. The verified source checkpoint is `5bbe8b65f37a4a2e713931b20be0b8f52a6937ee`, based on `d66de9f5729c5a77a4f8518a13001674f528cd53`.

## Implementation

| Area | Source | Behavior |
| --- | --- | --- |
| Note math | `crates/daw-core/src/note_tools.rs` | Quantize with tempo-aware humanize, legato, note length, transforms, seeded randomization, chord detection and stamping, Euclidean rhythms, and velocity math. |
| Editor commands | `crates/daw-ui/src/studio_piano_tools.rs` | Dialogs for configurable tools, application-level quantize preferences, generators, and note shortcut routing. |
| Multi-clip editing | `crates/daw-ui/src/studio_piano.rs`, `studio_midi_lanes.rs`, `studio_history.rs` | A shared Arrangement timeline and clip-qualified selection. Note and velocity edits go back to each owner. New notes and controller lanes use the active clip. Read-only ghosts follow song time in Arrangement and share the active clip start in Session. |
| Documentation | `crates/daw-ui/src/studio_settings_search.rs`, `docs/GETTING_STARTED.md`, `docs/FEATURE_MATRIX.md` | Searchable keyboard shortcuts and workflow instructions. |

Drawing and Quantize follow the visible GRID even when a clip starts between grid lines. Quantize remembers strength, swing, endpoints, and humanize. With no selection, note transforms use the active clip. With a selection, they work within each owning clip. Euclidean rhythm replaces the focused note with hits on its pitch, leaving other existing notes in place.

## Verification

| Check | Result |
| --- | --- |
| `cargo +1.97.0 fmt --all -- --check` and explicit rustfmt check for the Piano Roll include files | Passed |
| `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo +1.97.0 test --workspace --locked` | 830 passed, 19 ignored. Core rose from 125 to 130 and UI from 336 to 345 against the previous recorded checkpoint. |
| `git diff origin/main...HEAD --check`, SPDX/provenance and third-party notice checks | Passed |
| Pinned native debug build | `rusty --version` reported `5bbe8b65f37a`. |

The automated UI suite covers one undo and redo for every transform across two owning clips, both generators, note and lane target isolation, keyboard timing and velocity, chord detection, shared-grid snapping and swing at off-grid clip starts, read-only Session ghosts, and the quantize preference round trip. A pointer event test right-clicks an actual rendered ghost rectangle and checks the project and selection.

The first compiled checkpoint `2ce3acc74a10` ran under Xvfb with a private PulseAudio null sink and an isolated profile. Mouse and keyboard input opened two Arrangement clips, showed a C major chord at the playhead, quantized one active clip and then both selected clips, and undid each edit once. The same run wrote a five-hit Euclidean rhythm and a four-voice in-key chord to their respective clips, then restored both with single undos. Saved MIDI data independently confirmed these results. The third clip retained its original timing. Captures and saved project comparisons are recorded in the local brief handoff.

## Owner acceptance

1. Select a loose riff and apply 70% Quantize with Q. Listen to the result and undo once.
2. Select a chord and use **Tools → Strum** with a 60 ms downward sweep.
3. Turn on **In key**, enable a minor seventh stamp with an inversion, and click the grid to place it.
4. Open a hat clip in Piano Roll, focus a hat note, then use a Euclidean rhythm with five pulses over sixteen steps.
5. Shift-click two Arrangement MIDI clips, edit both, and check clip colors, ghost notes, and the playhead chord display.

Physical listening and independent review remain pending. The release installation is gated on integration from `main`.
