# Launch 250: warp markers and loop tempo (partial, 13 December 2026)

Branch `launch/250-warp-markers-tempo` from main `fdd1bc1f1b8f0db7dc28345ea810488f21c7f4cf` (PR 145, the accepted 240 resident Tonal/Texture map). No 250 branch, PR or writer existed at pickup. Draft PR 147 (`launch/240-slice5b-timing`) is open on the same map and was not touched.

**Status: IMPLEMENTED in part. Not merged, not installed, not reviewed. Nothing here is visible in the app yet.**

Work was done on a Windows machine with no Linux toolchain. `daw-core` builds and tests there. `daw-engine` and `daw-ui` do not (ALSA, JACK, PulseAudio, the Signalsmith C++ shim), so the engine files were tested through a stand-in crate that compiles `onset_flux.rs`, `slicing.rs` and `tempo.rs` with a local `StereoFrame`. They have not yet been compiled inside the workspace. The first CI run on the PR is that check.

## What is in the branch

| Slice | State | Where |
| --- | --- | --- |
| 1. Edit one accepted map | Core done and tested. Editor wiring pending (slice 3). | `crates/daw-core/src/warp_edit.rs` |
| 2. Detect once per prepared source | Analysis done and tested outside the workspace. Worker, cache by media revision, import and Library display pending. | `crates/daw-engine/src/onset_flux.rs`, `tempo.rs`, `slicing.rs` |
| 3. Gestures and commands | Not started. Needs `daw-ui` under Xvfb. | |
| 4. Measure the moved transient | Not started. Needs the real graph and export harness. | |

Slice 1 uses only `WarpSettings.map`, `WarpMap::validate`, `source_to_tick`, `tick_to_source` and `trimmed`. No persisted field, schema number or dependency was added. A marker is keyed by its source frame in the map's sample rate.

Slice 2 moves the energy-flux stage out of `slicing.rs` into `onset_flux.rs` (`FluxStream`, chunked with carry-over) and reuses it unchanged for drum slicing. `tempo.rs` scores the flux autocorrelation over 60 to 200 BPM, fits period and beat phase to the onsets, reports half and double candidates and a 0 to 1 confidence, and returns `None` for silence or weak periodicity. `TempoEstimate::for_loop` applies trim and meter at consumption and takes the exact tempo from a whole-bar loop only when length and phase agree with the measurement.

## Checks run

Rust 1.97.0, `x86_64-pc-windows-gnu`.

- `cargo test --locked -p daw-core warp`: 12 unit and 2 fixture tests passed, including `warp_markers_round_trip_with_trim_tempo_changes`.
- `cargo test --locked -p daw-core`: 223 passed, 1 failed. The failure is `preset::tests::lv2_uri_class_ids_stay_inside_one_preset_folder`, a path-separator assertion that fails the same way on untouched main under Windows.
- `cargo clippy --locked -p daw-core --all-targets -- -D warnings`: clean.
- Stand-in crate for the engine files: 16 passed (2 flux, 6 existing slicing, 8 tempo); strict Clippy clean; `rustfmt --check` clean.
- Mutation checks: removing the move clamp fails 2 tests; skipping the onset grid fit fails 2; dropping the chunk carry fails 2.

Tempo fixtures, 8-beat clean clicks at 44.1 and 48 kHz: 90, 100 and 120 BPM measured within 0.06 BPM, beat phase within one hop, also with a leading rest. 48 beats at 100 BPM within 0.2 BPM.

Half/double record (acceptance row):

| Fixture | Rate | Reported | Score | Other tempo | Its score | Confidence |
| --- | --- | --- | --- | --- | --- | --- |
| 180 BPM clicks, every second at 0.3 of 0.8 | 44.1 kHz | 90.00 | 0.951 | 180.00 (double) | 0.666 | 0.450 |
| same | 48 kHz | 89.99 | 0.972 | 179.98 (double) | 0.660 | 0.467 |
| 180 BPM clicks, one level | 44.1 kHz | 180.03 | 0.986 | 90.02 (half) | 0.961 | 0.966 |
| same | 48 kHz | 179.98 | 0.992 | 89.99 (half) | 0.983 | 0.961 |

## Acceptance rows

| Row | Status |
| --- | --- |
| Marker moved by one beat moves the transient by one beat | Map level TESTED (64,000 at tick 1,920 to 2,880, neighbour stays at 3,840). Rendered audio PENDING (slice 4). |
| Stable marker order, boundary timing | Map level TESTED. Editor and reopen through the project file PENDING. |
| One-step undo | PENDING (slice 3). |
| Confidence on half/double examples | RECORDED above. |
| Export equals playback, `rt_no_alloc`, legacy `warped` fixture, 16 stretched tracks | PENDING (slice 4). Not re-run here. |
| Owner checks 4 and 5, listening | PENDING on the owner's machine. |

## Next action

Run the repository CI on this branch. Then slice 3 in `studio_audio_editor.rs` (read `.agents/skills/rusty-design/SKILL.md` first), then slice 4.
