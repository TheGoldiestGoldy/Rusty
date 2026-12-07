# Launch 08A track-input recording

**4 December 2026 · Codex · `launch/08a-routing`**

## 1. What changed

- Audio tracks can select a peer's Pre FX, Post FX or Post Mixer stereo
  signal, or the Master mix. Armed tracks monitor peer taps through the
  receiving channel. Master is already audible through the main output.
- Tap routes participate in graph ordering and plug-in delay compensation.
  The input selector, group assignment and project loader reject feedback.
- The active graph writes raw stereo frames into a bounded queue. The
  existing WAV writer handles disk I/O. It skips the tap's PDC latency at
  the start, then places the take at the exact project sample captured.
  Tempo-map ticks plus an optional sub-tick offset preserve that position.
- Audio plug-in inserts now run before the channel fader and pan. The
  MIDI instrument runs before its channel effects. Those positions keep
  the Pre FX and Post FX taps meaningful for plug-in tracks.
- Integrated main at `94b67ed640892a411aaf560982f7698342d1eb57`. Retained
  schema 5 handling, native effect automation, send ramps, master automation
  lanes, and Arrangement group folding.

## 2. UI evidence

The release app ran in Xvfb with Mesa software rendering and isolated XDG
paths. In Arrangement, the input menu showed Master and the three tap
stages for Kick. Selecting Pre FX updated the track's input help and the
status line. Local captures are in `target/08-taps-gui/`.

## 3. Verification

| Check | Command or evidence | Result |
| --- | --- | --- |
| Format and whitespace | `cargo +1.97.0 fmt --all -- --check` and `git diff --check` | Passed |
| Workspace gates | `xvfb-run -a cargo +1.97.0 test --locked --workspace` | 781 passed, 0 failed, 19 ignored on the merged source |
| Strict Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Release callback allocation guards | `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 42 passed, including capture start, write, stop and retirement |
| Release app | `cargo +1.97.0 build --release --locked -p daw-ui` | Passed |
| Sample alignment | `track_post_mixer_take_matches_pdc_output_and_reopens_at_the_exact_sample` | 2,601 stereo frames matched exactly. The source limiter had nonzero latency and the master had additional parallel-path delay. The take started at frame 173, between musical ticks, and replayed the same sequence after reopening the project and WAV |
| Stage and Master behavior | `tap_stage_latency_excludes_inserts_only_for_pre_fx` and `master_recording_clamps_like_output_and_stops_before_wrap` | Passed |

## 4. Limits

Track-input takes stop at a timeline discontinuity, including an Arrangement
loop wrap, or a full capture queue. The file preserves the contiguous prefix.
Physical device playback and listening remain owner acceptance checks.
Independent review remains due for the callback and project-format changes.

## 5. Remaining work

Continue with CLAP/VST3 insert sidechains and the configurable solo-safe
controls. Utility, metering, colours and the mixer layout remain in PR B.

## 6. Git

The tap implementation is in `f0f4238` and the merged, tested source is
`e48a911` in [draft PR #72](https://github.com/TheGoldiestGoldy/Rusty/pull/72).
Logs and captures are local under the ignored `target/` directory.
Coordinator dispatch remained paused.

## 7. Handoff

Use the current entry of `08-mixer-and-routing.md` for ownership, the
latest branch revision and the next step. The stage-specific routes are in
`graph.rs`. `track_capture.rs` owns the bounded producer and project-frame
accounting. The WAV writer and reopened clip regression are in
`studio_recording.rs`.
