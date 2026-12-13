# Launch 250: warp markers and loop tempo (13 December 2026)

Branch `launch/250-warp-markers-tempo` from main `fdd1bc1f1b8f0db7dc28345ea810488f21c7f4cf` (PR 145, the accepted 240 resident Tonal/Texture map). No 250 branch, PR or writer existed at pickup. Draft PR 147 (`launch/240-slice5b-timing`) is open on the same map and was not touched.

**Status: IMPLEMENTED, four slices. Draft PR 149. Not merged, not installed, not independently reviewed, not seen or heard in the running app.**

Work was done on a Windows machine with no Linux toolchain. `daw-core` builds and tests there. `daw-engine` and `daw-ui` were compiled and tested only on GitHub Actions in the contributor's fork (`ilangoldbu-code/Rusty`, ubuntu-24.04, Rust 1.97.0, Xvfb, locked Cargo). Nobody has run the app with these changes.

## What is in the branch

| Slice | State | Where |
| --- | --- | --- |
| 1. Edit one accepted map | Done, tested | `crates/daw-core/src/warp_edit.rs` |
| 2. Detect once per prepared source | Done, tested | `crates/daw-engine/src/onset_flux.rs`, `tempo.rs`, `slicing.rs`; worker and cache in `crates/daw-ui/src/studio_warp_markers.rs` |
| 3. Gestures and commands | Done, tested without a screen | `studio_warp_markers.rs`, `studio_audio_editor.rs` |
| 4. Measure the moved transient | Done for the resident path | tests in `studio_warp_markers.rs` |

Slice 1 uses only `WarpSettings.map`, `WarpMap::validate`, `source_to_tick`, `tick_to_source` and `trimmed`. No persisted field, schema number or dependency was added. A marker is keyed by its source frame in the map's sample rate.

Slice 2 moves the energy-flux stage out of `slicing.rs` into `onset_flux.rs` (`FluxStream`, chunked with carry-over) and reuses it unchanged for drum slicing. `tempo.rs` scores the flux autocorrelation over 60 to 200 BPM, fits period and beat phase to the onsets, reports half and double candidates and a 0 to 1 confidence, and returns `None` for silence or weak periodicity. `TempoEstimate::for_loop` applies trim and meter at consumption. `TempoAnalyses` runs the analysis on a worker thread in 65,536-frame chunks, once per asset id and sample rate, and drops a result whose request was superseded (a recorded take replacing a file forgets the old asset). Import announces the estimate in the status line. The Library player shows the tempo of the auditioned sound, measured on its decode thread after playback has its audio. Neither writes to the project.

Slice 3. Every command materialises the map the clip already plays (the saved map, or the straight follow-tempo or ratio map), edits it through `warp_edit`, and publishes only when the map changed.

- Double-click on the waveform adds a marker at the displayed source position (inverse map), timing unchanged.
- Dragging a marker previews in transient editor state through the same map the waveform draws from. The project is written once, on release. Escape cancels. Snap uses the project grid in project time; the map then clamps strictly inside the neighbours.
- The drag grabs the marker under the press point, not under the pointer after the drag threshold (review-bot finding on PR 149, fixed in the egui mapping; that mapping still has no test).
- Right-click deletes an interior marker. Endpoints are refused.
- Detected beats without a marker are drawn as short ticks. "apply beats" adds the missing ones as one edit and keeps existing anchors.
- "set 1.1.1 here" trims the clip's left edge to the selected marker with the existing trim, so that source frame is clip-local tick 0. The audio stays where it was on the timeline; tempo and other clips are untouched.
- "warp from here" keeps the selected marker and the map before it and removes later interior markers.
- Refused with a message: modes other than Tonal and Texture, legacy `warped` clips, streamed assets, frozen tracks, recorded session clips.

Slice 4 measures the brief's fixture through the editor gesture, not by writing the map.

## Checks run

Fork run on the dev branch (same code as this branch plus a fork-only workflow file), ubuntu-24.04:

- `cargo fmt --all -- --check`: clean.
- `cargo clippy -p daw-ui --all-targets --locked -- -D warnings`: clean.
- `cargo test -p daw-ui --locked warp_marker_tests` under Xvfb: 8 passed, 1 ignored (the timing test).
- `cargo test -p daw-engine --locked --lib tempo`, `cargo test -p daw-core --locked warp`: passed.

Earlier, on `469ae36` (slices 1 and 2 core): the full "Rust checks" workflow passed in the fork, all 17 steps, including the workspace tests and release `rt_no_alloc`. The full workflow result for the final head is in PR 149.

Windows, Rust 1.97.0: `cargo test --locked -p daw-core warp` 12 unit and 2 fixture tests; strict Clippy on `daw-core` clean. `cargo test -p daw-core` has one failure, `preset::tests::lv2_uri_class_ids_stay_inside_one_preset_folder`, a path-separator assertion that fails the same way on untouched main under Windows.

Mutation checks were run for slices 1 and 2 (removing the move clamp fails 2 tests; skipping the onset grid fit fails 2; dropping the chunk carry fails 2). None were run for the `daw-ui` code.

### Moved transient (slice 4)

Two bars of 4/4 clicks at 90 BPM, 48 kHz float, 256,000 source frames, in a 120 BPM project: 7,680 ticks, 192,000 output frames. The click at source frame 64,000 is 0.9, the others 0.5. Markers at source 64,000 (tick 1,920) and 128,000 (tick 3,840); source 96,000 left unmarked. The marker is dragged in the editor at 37.5 frames per pixel, scrolled, snap on, to tick 2,880.

| Measured in the lossless export | Before | After |
| --- | --- | --- |
| Loudest sample (the marked click) | frame 48,000, level 0.900 | frame 72,000, level 0.900 |
| Level left in 45,000..51,000 | | 0.000 |
| Neighbour at tick 3,840 | frame 96,000 | frame 96,000 |

- Playback graph output in 441-frame callbacks equals the decoded export for all 384,000 samples (same f32 samples, start and gain).
- Undo restores the original map and the original export exactly. Redo and save, reopen reproduce the edited export exactly.
- A legacy `warped: true` clip without a warp block reopens unchanged, refuses every marker gesture and renders audio.

### Tempo

Fixtures, 8-beat clean clicks at 44.1 and 48 kHz: 90, 100 and 120 BPM within 0.06 BPM, beat phase within one hop, also with a leading rest. 48 beats at 100 BPM within 0.2 BPM. Silence returns no tempo.

Through the app's worker on the slice 4 file: measured 89.989 BPM, whole-bar result 90.000 BPM over two bars, eight beats at exact multiples of 32,000 frames, confidence 0.889. The project was identical before and after analysis, with no undo step. Import and editor read the same cached estimate.

Half/double record:

| Fixture | Rate | Reported | Score | Other tempo | Its score | Confidence |
| --- | --- | --- | --- | --- | --- | --- |
| 180 BPM clicks, every second at 0.3 of 0.8 | 44.1 kHz | 90.00 | 0.951 | 180.00 (double) | 0.666 | 0.450 |
| same | 48 kHz | 89.99 | 0.972 | 179.98 (double) | 0.660 | 0.467 |
| 180 BPM clicks, one level | 44.1 kHz | 180.03 | 0.986 | 90.02 (half) | 0.961 | 0.966 |
| same | 48 kHz | 179.98 | 0.992 | 89.99 (half) | 0.983 | 0.961 |

### 16 stretched tracks

`sixteen_stretched_tracks_callback_timing` (ignored by default), release build, GitHub-hosted runner, 4 vCPU Intel Xeon 6975P-C. 16 Tonal tracks each playing the edited map, 48 kHz, 256-frame callbacks, 750 callbacks, budget 5,333 µs. This is a shared virtual machine, not audio hardware.

| Run | p50 | p99 | max | Misses |
| --- | --- | --- | --- | --- |
| 1 | 320 µs | 355 µs | 397 µs | 0 |
| 2 | 319 µs | 354 µs | 374 µs | 0 |
| 3 | 321 µs | 366 µs | 443 µs | 0 |

No 240 measurement for this row was found in the handoff, so none is cited.

## Acceptance rows

| Row | Status |
| --- | --- |
| Marker moved by one beat moves the transient by one beat | TESTED in export and playback, resident Tonal. |
| Stable marker order, boundary timing | TESTED: crossing clamps one tick inside the neighbour, endpoints refused, reopen through the project file. |
| One-step undo for add, move, delete, apply, set 1.1.1, straighten | TESTED. No-ops add no step. |
| Gestures at non-default zoom and scroll, snap on and off | TESTED through the editor's pointer handler. The egui event mapping itself (double-click, drag, right-click on the waveform) has NOT been exercised: no screen. |
| `warp_edit_retains_source_media` | TESTED. |
| Confidence on half/double examples | RECORDED above. |
| Export equals playback | TESTED, resident path. |
| Streamed path | NOT DONE. 240 left streamed warp open; marker edits refuse streamed assets. |
| Legacy `warped` loading | TESTED. |
| `rt_no_alloc` | No audio-thread code changed. Passed on `469ae36`; result for the final head is in PR 149. |
| 16 stretched tracks | RECORDED above, CI runner only. |
| Texture mode | NOT separately measured; it uses the same map path as Tonal. |
| Replacement during Library preview | By construction only (each audition gets a new result slot). No test. |
| Design rubric and screenshot of the compiled app | PENDING. Cannot be produced without a Linux machine. |
| Owner checks, listening, hardware | PENDING on the owner's machine. |

## Design notes

Surface: detail strip of a dense editor. Copy is lowercase. Markers are 1 px lines with a square head in `STUDIO_DIM`, `SUNSET` when selected; proposals are short `STUDIO_DIM` ticks. Nothing animates. Deviation: the new row adds three buttons and a readout to a strip that already holds more than four controls; splitting the strip into pages is a layout decision for the owner.

## Next action

Owner or an independent reviewer: build the branch on Linux, open a Tonal clip, try the gestures, and listen. Then decide on the streamed path and on the detail strip layout.
