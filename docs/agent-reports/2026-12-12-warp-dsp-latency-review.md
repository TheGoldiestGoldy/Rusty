# Warp-voice latency review (measured, read-only)

Scope: read-only review of the warped-voice latency compensation at speed changes. The repository was not modified by the reviewer. The harness lived in a scratch directory and linked the repository's `crates/daw-stretch/src/lib.rs` and the vendored shim, built with `rustc`, outside the shared cargo target. The report was written by the reviewer and copied here by the orchestrator.

## 1. Latency by speed

Preset `DefaultSplit`, 48 kHz, pitch 2.0 semitones Tonal, tonality 0. `input_latency = 2880`, `output_latency = 4320` (`crates/daw-stretch/src/lib.rs:137,143`; vendored header lines 42–47).

| speed | measured delay (frames) | `in/speed + out` | residual |
|---|---|---|---|
| 0.25 | 15796 | 15840 | -44 |
| 0.5 | 10091 | 10080 | +11 |
| 0.75 | 8160 | 8160 | 0 |
| 0.889 | 7561 | 7560 | +2 |
| 1.0 | 7200 | 7200 | 0 |
| 1.2 | 6724 | 6720 | +4 |
| 1.333 | 6483 | 6481 | +2 |
| 1.6 | 6120 | 6120 | 0 |
| 2.0 | 5752 | 5760 | -8 |
| 2.2 to 4.0 | not measurable | | |

The delay follows `in/speed + out` for speeds 0.25 to 2.0. Above 2.0 the click could not be read: its peak output was 0.94 at 2.0, 0.015 at 2.2, 0.006 at 2.667 and 0.004 at 4.0 (source peak 0.8). A 1 kHz steady sine kept its level within 0.25 dB up to 2.667 and was −3 dB at 4.0. Transients are therefore lost above roughly 2.2×.

## 2. Error model

The skip is fixed at priming: `skip = round(in/s0 + out)`, with `s0` the speed at the write quantum (`warped_clip.rs`, `Work::prime`). After a change to speed `s`, the steady landing error is

    e(s) = in/s + out − skip · s0/s = out · (1 − s0/s)

Positive means late. Fit with `s0 = 0.889`, `out = 4320`:

- Segment at `s = s0`: 0 (measured +20, +6).
- Segment at `s = 1.333`: 1440 (measured 1439 to 1442, steady). A skip sweep (0, 2880, 7560, 9000) gave 6479, 4559, 1439, 479 against the model 6480, 4560, 1440, 480.
- Segment at `s = 2.667`: the model predicts a steady 2880. The measured ramp (1875 to 2861) could not be confirmed: those clicks are about 40 dB down, so the figures measure residual energy. The ramp is unexplained.

Corrections to the first-pass analysis:

- The segment speed in the fixture's last segment is 1.333 (source frames per output frame), not 0.75 (which is out/src).
- `warped_clip.rs` subtracted `pending` where the adapter emits buffered frames first (`adapter.rs`, `pending_output_frames`), so the next quantum starts at `write + pending`. The sign was fixed in this change, with a failing-first test `next_scheduled_quantum_follows_the_buffered_output`.

## 3. Options

(a) Discard change at a knot. The needed shift is `out·(s − s0)`, about 1920 source frames (40 ms) at the 72000 knot. Splicing that much audio is audible. Rejected.

(a') Continuous correction spread over a ramp of L frames. Speed offset about 8% for L = 0.5 s, about 2% for L = 2 s. Artifact: time-stretch deviation during the ramp, no pitch change, no level dip. Not verified for transients.

(b) Re-prime at each knot. A fresh start at `S(knot)` with `skip = in/s + out` gives about zero residual for `s <= 2`. A crossfade of F frames leaves the old stream drifting `F·(s − s0)/s`, about 80 frames at F = 240. Artifact: a level dip proportional to the timing mismatch. For a 1 kHz tone 80 frames is about 1 radian, so a dip of several dB is possible; it must be measured. Restart allocates, so it must run off the audio callback.

Recommendation from the reviewer: (b) with a 240-frame equal-power crossfade, with its artifact bounded to the fade. Not yet implemented or measured.

## 4. Can the tolerance be met?

Timing: yes, for segments where transients survive (`s <= 2`). Constant-speed residuals are at most 11 frames, and the knot error is a closed form that a correction can remove.

Transients: not above about 2.2×. Clicks there are about 40 dB down, so no timing correction can land them within 1000 frames. The 128000-frame assertion in `tonal_warped_clip_export_matches_playback` cannot pass with a 2.667× segment. The coordinator decided to cap warp speed at 2.0× (see `docs/KNOWN_LIMITATIONS.md`) and rebuild only the stress fixture to stay within the cap. The tolerance is unchanged.

## 5. Lookahead

Expressible with the current API. `start()` reads pre-roll before `source_frame` (`adapter.rs`), so priming earlier works. Continuous pre-shifting goes through the `render_scheduled` speed closure. A read-offset step is discontinuous. Priming earlier does not change the error, because `e` depends on `s0` vs `s`, not on where priming starts.

## 6. Next steps

1. Add a daw-stretch test that `D(s) = in/s + out` holds within 16 frames for `s` in {0.5, 1, 1.6, 2}. (Not yet added.)
2. Implement (b) at knots with a 240-frame equal-power crossfade on the worker, reusing the `prime_seam` path. Acceptance: knot step ratio ≤ 1.05, tone dip < 0.5 dB, landing residual < 50 frames for `s <= 2`. (Not yet implemented.)
3. Confirm the transient limit with the coordinator's cap decision (done: 2.0×).

Limits: single-rate harness, tonality 0, ticks converted at the 120 BPM the test asserts, no physical audio, delay above 2.2× not measured.

## Status at this report

- Sign fix at `warped_clip.rs` (`prime` and `prime_seam`): applied, with a failing-first test.
- Speed cap at 2.0× (`MAX_WARP_SPEED`): engine (`WarpPlaybackMap::new_capped` clamps and reports; `new` refuses), render clamps, editor control range and an on-screen note for follow-tempo.
- Stress fixture: rebuilt so every segment is within 0.25–2.0×. Its last click lands at 106401 against 104000 (error +2401). The timing tolerance (±1000) is **not** met. The per-knot compensation fix is **not** implemented.
