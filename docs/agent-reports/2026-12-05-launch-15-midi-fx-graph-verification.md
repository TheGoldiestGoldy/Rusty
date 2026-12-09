# Rusty agent report: 2026-12-05 / Launch 15 MIDI-FX graph verification

> **Status:** Local verification checkpoint. Device-control gaps, independent review and owner acceptance remain open.
> **Historical checkpoint (superseded by brief 170).**
>
> **Workspace:** `launch/15-midi-effects` worktree
> **Agent:** OpenCode GPT-6.2 Sol, 5 December 2026 WET. Subscription counters and reset times unknown.

## 1. What I implemented

| Area | Exact files | Result |
| --- | --- | --- |
| Stop and loop wrap | `crates/daw-engine/src/engine.rs`, `crates/daw-engine/src/graph.rs` | Release the prior lap's MIDI-FX voices and clear its queued events before replaying MIDI at the loop start. Stop also clears MIDI FX in a fading graph. |
| Live edits | `crates/daw-engine/src/midi_fx.rs`, `crates/daw-engine/src/graph.rs` | Carry pending gates and strums when the device layout matches, including events queued directly for the instrument. A held CHORD retains its original pitches for release. On removal, the new chain chases held input without inheriting the old voices, and adopted plugin bridges get all-notes-off before that chase. |
| Regressions | `crates/daw-engine/tests/midi_fx_lifecycle.rs`, `crates/daw-ui/src/studio_export.rs` | Six allocation-guarded lifecycle cases and one float-WAV parity fixture for seeded RANDOM, NOTE LEN and an authored Chance lane. |
| Documentation | `AGENTS.md`, `CHANGELOG.md`, `docs/AUDIO_ENGINE.md`, `docs/FEATURE_MATRIX.md`, `docs/KNOWN_LIMITATIONS.md` | Recorded lifecycle behavior, verification and remaining scope. |

## 2. Current state and real screenshots

Headless only. The parity fixture compared independently compiled playback and export sample for sample at 48 kHz with playback callback sizes of 63, 441 and 1,024 frames. The fixture checked that random pitches varied and that the rendered notes ended at their scheduled NOTE LEN frame. The plugin lifecycle fixture inspects messages at an in-process test bridge. No desktop, physical MIDI or listening evidence was collected.

## 3. Verification

Rust 1.97.0, with `CARGO_TARGET_DIR` set to the isolated worktree's `target/`.

| Check | Command | Observed result |
| --- | --- | --- |
| Baseline after the seed change | `cargo +1.97.0 test --workspace --locked` | 815 passed, 0 failed, 19 ignored. |
| Lifecycle regressions before repair | `cargo +1.97.0 test -p daw-engine --locked --test midi_fx_lifecycle` | Stop passed. Loop wrap, ARP gate handover, CHORD strum/edit handover and device removal failed. |
| Seeded export parity | `cargo +1.97.0 test -p daw-ui --locked seeded_midi_fx_export_matches_playback_with_authored_automation` | Passed. |
| Final workspace | `cargo +1.97.0 test --workspace --locked` | 822 passed, 0 failed, 19 ignored. |
| Realtime allocation and lifecycle | `cargo +1.97.0 test -p daw-engine --release --locked --test midi_fx_lifecycle --test rt_no_alloc` | 6 lifecycle and 44 realtime allocation cases passed. |
| Formatting and whitespace | `cargo +1.97.0 fmt --all -- --check`; `git diff --check` | Passed. |
| Strict Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed on the CI-pinned toolchain. The host default is Rust 1.100.0; the seven previously reported `chunks_exact` lint sites were not changed. |

## 4. Known issues and limitations

| Brief gap | Source inspection |
| --- | --- |
| ARP free rate | `midi_effect_params` and `arp_interval_frames` offer synced divisions and no free-ms mode. |
| ARP retrigger | `process_arp_input` starts the clock when it receives the first note of a run; there is no off/note/beat control. |
| CHORD interval velocity | `process_chord` uses the incoming velocity for all added tones. |
| NOTE LEN sync | `process_note_length` schedules from `Length ms`; the saved division does not drive timing. |
| RANDOM scale-aware | `process_random` applies a semitone offset without scale remapping. |
| RANDOM explicit seed | `MidiFxDevice::from_model` derives the seed from project name, kind and device UID. The saved explicit seed is unused. |
| SCALE skip | `scale_note` returns the incoming note when fold is off and the pitch is out of scale. |

Additional source findings: ARP uses the opening tempo, has no dotted divisions, caps gate at 100%, and its Steps value is unused. CHORD in-key uses C major. NOTE LEN's Note-off switch forwards the input release rather than triggering a note on release. MIDI-FX automation applies ramp targets at dispatch; it does not interpolate between them. SCALE and PITCH recompute pitch at note-off, so a held-note mapping edit can still leave the original pitch sounding. At loop wrap, tracks with enabled MIDI FX release live-held as well as Arrangement voices.

## 5. Remaining priorities

1. Reproduce and repair held-note mapping changes for SCALE and PITCH. Qualify MIDI-FX automation timing with more than a single authored point.
2. Obtain independent review of the exact authorized candidate, then run the brief's five owner GUI/listening flows: ARP on SYN-1, triplet/two octaves, in-key CHORD, ARP automation, export parity.
3. Implement the outstanding expressive controls in the brief, then extend the fixtures to exercise their behavior.

## 6. Git state and deliverables

- `launch/15-midi-effects`, base and HEAD `d66de9f5729c5a77a4f8518a13001674f528cd53`; uncommitted, unpushed, no PR, merge or installation.
- Verification logs are under `target/midi-fx-graph-*`, `target/midi-fx-lifecycle-*`, `target/midi-fx-export-parity.log` and `target/midi-fx-release-rt.log`.
- `target/midi-fx-graph-source.sha256` records the changed Rust sources plus the workspace manifest and lockfile.
- Test material consists of generated project notes and a temporary WAV. No credentials or external data were used.

## 7. Next-agent handoff

Read `agents/15-midi-effects.md` in the launch plan. Retain the current isolated checkout and verify live ownership before resuming. Coordinator dispatch was paused and disabled after the separate 25B quota failure; this local pass did not change it. Preserve the owner Git and manual acceptance decisions.
