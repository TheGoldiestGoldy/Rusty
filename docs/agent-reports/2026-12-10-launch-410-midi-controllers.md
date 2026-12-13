# Rustie Agent Report: 2026-12-10 / MIDI controllers and external MIDI

> **Status:** Implemented; independent review at `ea542c9` completed and its findings fixed in the delivery pass below; physical acceptance and install pending.
> **Workspace:** `/home/johnny/Projects/Rustie-wt/410-midi-controllers`
> **Agent and date:** OpenCode, 10 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Mapping model and math | `crates/daw-core/src/midi_map.rs`, `crates/daw-core/src/lib.rs`, `crates/daw-core/src/model.rs` | Port/channel/CC-or-note identity; absolute, relative 2C, relative binary offset, toggle and momentary modes; pickup/jump; normalized parameter and transport targets; generic template. `Project.midi_mappings` and per-track `midi_input`/`midi_out` are additive `#[serde(default)]` fields. | Working, unit tested |
| Native parameter write | `crates/daw-core/src/params.rs` | `BuiltinEffect::set_param_value` writes any live effect parameter by stable bank index, the inverse of `param_values`. | Working, unit tested |
| Multiport input and hotplug | `crates/daw-ui/src/studio_midi_input.rs`, `studio.rs` | One connection per enabled port, per-channel destination tables, per-track port/channel filter, one-second hotplug scan, panic on disconnect. | Working, synthetic tests |
| Learn, mappings UI, transport actions | `crates/daw-ui/src/studio_midi_map.rs`, `studio_views.rs` | Ctrl+M/MIDI key window, target arming, mode and takeover editing, project and global mapping lists, transport/scene/clip/track actions. | Working, synthetic tests |
| Persistence | `studio_midi_map.rs`, `studio_settings.rs` conventions | Per-port flags in `midi-ports`, global transport mappings in `midi-global-mappings.json`, project mappings in the project. | Working, round-trip tests |
| Computer-key MIDI | `studio_midi_input.rs`, `studio_instruments.rs` (existing audition left intact) | K/KEYS toggles A-K notes through the shared routed copy, recording, panic and hardware-throw path; each held key remembers the node that received its note-on. Z/X octave, C/V velocity. | Working, not yet hearing-tested |
| MIDI out and external return | `studio_midi_map.rs`, `studio_input_calibration.rs` | Per-track output port/channel, live hardware throw with panic on route removal/exit, return input picker and millisecond offset stored as a manual input calibration on a created return track. | Live throw and offset path implemented; external sequencing of clips is not included |
| Docs | `CHANGELOG.md`, `docs/FEATURE_MATRIX.md`, `docs/KNOWN_LIMITATIONS.md` | Feature row, limits and changelog updated. | Done |

## 2. Current state and real screenshots

No running-app screenshot: this session did not open the GUI. Synthetic fixtures exercise decode, routing, mapping math, learn capture, persistence and disconnect panic.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `rusty-cargo +1.97.0 fmt --all -- --check` | Passed |
| Clippy | `rusty-cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Focused mapping tests | `rusty-cargo test -p daw-core midi_map --locked` | 12 passed |
| Effect parameter write | `rusty-cargo +1.97.0 test -p daw-core midi_map_set_param_value` | 1 passed |
| Live MIDI engine | `rusty-cargo +1.97.0 test -p daw-engine --test live_midi` | 3 passed |
| UI MIDI tests | `xvfb-run … test -p daw-ui midi_ --locked` | 67 passed |
| Workspace tests | `xvfb-run … test --workspace --locked` | 617 passed, 0 failed, 32 ignored; `daw-ui` 455 passed, 30 ignored |
| rt_no_alloc | `rusty-cargo test -p daw-engine --release --locked --test rt_no_alloc` | See handoff; no audio-callback code changed |

## 4. Known issues and limitations

- Mapping values are applied on the UI thread through existing live banks; no audio-callback path was added.
- Next/Previous Marker mappings use the locators merged in brief 260.
- MIDI clock in/out, Link and MPE remain brief 420.
- Hardware MIDI out sends live input and computer-key notes. Sequenced clip notes are not sent to external hardware because the engine has no MIDI-out event path yet; this is the largest remaining software gap for the external-instrument workflow.
- The external return track is created from the picker and uses the existing manual input calibration; the physical round trip still needs measurement with the owner's synth.
- No physical controller or listening acceptance was performed.

## 6. Independent-review fixes · 11 December 2026

The review at `ea542c9` found three hanging-note paths and one multiport-reset
defect. This pass fixes them and the mapping/calibration issues it found:

- Input-port disconnect no longer removes an external output by input name;
  controller panic (CC120/123) now panics every external output, and live notes
  remember the output port/channel that received them so a release follows the
  same route after a track or route change. A route channel change also panics
  the old port.
- The shared reset is now a generation counter, so every open port clears its
  held/sustain state, not only the first router to see the flag.
- Computer-key notes remember the node that received each note-on, so a release
  after a track-selection change cannot hang the old track.
- Pickup compares the mapped value to the parameter instead of the raw 0..1
  value; relative steps scale to the actual `min`..`max` span; a momentary
  release with no preceding press no longer writes the minimum.
- The external-return offset uses the return track's real channel map and the
  observed JACK buffer, preserves measured/reported calibration values, and
  0 ms clears only the manual offset.
- Global mapping state is cleared on delete; native-instrument mappings now
  initialise missing `native_params` from defaults; `RoutedMidi` carries an
  `Arc<str>` port so the ALSA thread does not allocate a `String` per message.

Tests added: mapped-range pickup, narrow-span relative steps, momentary
first-release, multiport reset generation, and external-output ownership
cleanup.

## 5. What remains: next priorities

- P0: owner or reviewer validates the physical mapping steps (Ctrl+M, FILTER cutoff, Play pad, computer keys) and measures the external synth return.
- P0: independent review of the input-thread/shared-table change and the additive project fields.
- P1: engine-driven sequenced MIDI out to the configured hardware port if the external-instrument workflow needs clip playback, with exact-frame scheduling rather than a second clock.
- P2: Arrangement marker actions once markers exist; clock/sync UI in 420.
