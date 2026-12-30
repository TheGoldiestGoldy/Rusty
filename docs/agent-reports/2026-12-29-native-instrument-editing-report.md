# Rusty Agent Report: 2026-12-29 / native instrument editing

Updated 30 December 2026. Local implementation tested; not a merge, install or owner acceptance record.

## 1. What I implemented

- `studio_piano.rs`, `studio_piano_tools.rs`: a single-onset marquee selects notes. A band across successive onsets retains its musical span. Native copy and paste preserve offsets and clip ownership in one edit.
- `studio_devices.rs`, `studio_native_window.rs`, `studio_june.rs`, `studio_ladder.rs`: size memory per instrument, compact scroll access, proportional JUNE-6 lettering, controls and keyboard. The source occupies a separate bay, not the LDR-3 oscillator preview or JUNE-6 knobs.
- `graph/scope.rs`, `graph/block.rs`, `engine.rs`, `native_scope.rs`: graph-owned native lane scratch, one callback publisher after workers join, 256 most recent mono source samples before effects. The monitor and Session voices share a live device store. Only the current graph publishes. `studio_native_scope.rs` accepts fresh matching snapshots at most 30 times per second, clears on silence, switch or 150 ms without fresh data and cancels hidden requests. Rack selection follows the leaf, not the bus.

## 2. Current state and real screenshots

![Top: original and revised compact JUNE-6. Middle: resized JUNE-6 and LDR-3 playing. Bottom: same playing project, low branch selected then silent nested high branch selected.](2026-12-29-native-instruments.webp)

Disposable profiles, Xvfb and private null sinks. Baseline `1d378ff`; candidate built from the working source committed as `c84a78c7d6`. At 1600×1000 1× and 1024×640 1× and 2×, opened JUNE-6, LDR-3, Tines, PNO-1, EPN-1, SYN-1 and FM-1. Switched from the short editor to piano and checked keyboard visibility. Dragged the JUNE corner smaller, closed and reopened at that size. Played and released both synth keyboards with transport stopped. During loop playback switched from a sounding JUNE leaf to an idle LDR leaf in a nested rack and back. Master stayed active. After Stop the trace cleared; two settled captures were pixel-identical.

Design card: JUNE-6, shape a six-voice synth; landscape, cobalt drift → ridge, amber drive → sun, bone air → clouds, ember width → water. Drag macros, press keys. LDR-3 retains its ladder, pages and voice state. Both read source audio, idle trace blank, no new autonomous motion or additional synthesis. Tines keeps its existing strike display. Local visual assessment: existing identities and binding retained; no owner rubric or five-second acceptance claimed.

## 3. Verification

Private review of `427ea668eb` requested changes. The repaired build `b893e745437b8edc4bf33dbf8cd8f04833fcecb3` rejects growth over trimmed notes before touching any owner, handles Shift and Command chord marquees, discards expired and cut source history, and scales Ladder with the same transformed hit targets as the device strip. Repeated Ladder corner resizing and keyboard audition at all three sizes. Reopening at 2× restored the smaller chassis. The middle right capture is from this repaired build.

Rust 1.97.0, shared target, three build jobs, two test threads. Python and the initial isolated process checks preceded the repairs; the full matrix, release tests, build, format, layout, licences and Clippy ran again after them.

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo build --locked --release -p daw-ui` | Passed |
| `python3 scripts/check-source-layout.py`, `python3 scripts/check-license-compliance.py`, `python3 -m unittest discover -s scripts/tests` | Passed; 101 Python tests |
| `python3 scripts/test-local.py -p daw-engine --lib -- native_scope` | 2 passed, including concurrent publication and live swap |
| `python3 scripts/test-local.py -p daw-engine --test engine_process -- a_knob_reaches_the_engine_process render_workers_sound_the_same` | 2 passed |
| `python3 scripts/test-local.py -p daw-engine --release --test rt_no_alloc --test live_swap` | 108 passed, including monitored JUNE and Ladder output equality with and without observation |
| Focused UI tests including piano, window switching, scopes, rack Session/monitor, instrument families and repaint | 182 passed before review; 190 focused engine/UI cases passed after repair |
| `cargo build --locked -p daw-plugin-host -p rusty-test-clap`, then `CARGO_PROFILE_TEST_DEBUG=0 python3 scripts/test-local.py` | 3971 passed, 0 failed. One recording admission test passed on the harness's isolated retry. The earlier missing CLAP fixture did not recur. |

The second review found a delay before the first scope read could revive old audio. The final change expires the request from creation or the last distinct publication, even before the first display. The regression renders signal and silence without an intervening UI frame, checks a blank trace at 200 ms and verifies fresh audio at 240 ms. Repeated format, layout, licence, Clippy, release build and the fixture-backed isolated matrix: 3972 passed, 0 failed. Repeated nested rack low → high → low → stop; settled captures matched.

## 4. Known issues and limitations

The null-sink sessions logged callback timing gaps during startup. First key captures sometimes preceded active audio; traces appeared with active output, not on the key press alone. This is not a hardware latency or dropout qualification. Stable pixels are not proof of zero CPU use. No physical listening, hardware, owner feel or Beta acceptance.

## 5. What remains

Independent exact-head review before a draft PR. Hosted checks, approval, merge and clean-main installation are separate gates.

## 6. Git state and deliverables

Branch `polish/native-editing`, target `1d37ec45251beb287b44e080abb37ee930fdaaf9`. Implementation, tests, changelog, report and compiled-app captures. Only disposable projects and profiles used for screenshots.

## 7. Next-agent handoff

Review the complete branch against the target, including the earlier clipboard commits. Check callback ordering, store replacement, Session and nested branch isolation, phrase ranges and real window sizing. Do not treat the local matrix as hosted approval.
