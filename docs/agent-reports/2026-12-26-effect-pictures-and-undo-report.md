# Rustie Agent Report: 26 December 2026 / Pictures for three effects, and undo during a performance

> **Status:** Implemented. Owner acceptance of the pictures is still open.
> **Workspace:** `Rusty-wt/faces-undo`, branch `claude/faces-undo`
> **Agent and date:** Rusty Claude agent, 26 December 2026

## 1. What I implemented

The owner asked for pictures for Bitcrusher, Utility and Chorus "like the other effects in that same Astra style", and for the undo problem found in the previous review to be fixed.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Pictures | `studio_effect_stages.rs`, `studio_effect_faces.rs` | BITCRUSH creature, UTILITY seesaw and CHORUS choir. Each part is drawn from a setting. | Working |
| Faces | `studio_beat_fx.rs` | Knobs in one row under each picture. UTILITY's switches are beside its knobs. Names are above the knobs in chorus, delay and filter too. | Working |
| Rate display | `studio_beat_fx.rs` | Below 10 Hz a frequency knob shows two decimals. The chorus showed "0 Hz" at 0.45 Hz. | Working |
| Sampler | `studio_sampler.rs` | The face was 2.4 points too tall for its box. | Working |
| Dead output after Stop | `studio_audio_health.rs` | A performance whose stream dies around Stop now ends. The independent review found that it stayed open and would have blocked undo. | Working |
| Undo | `studio_history.rs` | `history_step` waits for a Session performance, as it did for audio and MIDI. The shortcuts, the menu, the mastering buttons and the history list all go through it. | Working |

All source paths are under `crates/daw-ui/src/`.

### Readout corrections

The choir shows the selected division directly. Short marks count four quarter notes and tall marks count four bars, independent of tempo and time signature. Free mode keeps the logarithmic frequency scale. The seesaw reserves a seat for each output even with no stereo spread. The square and circle keep their input polarity as they trade sides. Both pictures still read settings only, with no animation or signal simulation.

## 2. Current state and real screenshots

I looked at captures of the running debug app at default settings and at stronger settings, in an isolated display with a test project. The picture shows a test project at stronger settings.

![BITCRUSH, UTILITY and CHORUS in the running app](2026-12-26-effect-pictures.png)

### Spec card

```text
device: bitcrusher
job: make sound rough and blocky
metaphor: a round creature built from blocks
  c1 cobalt -> bits       -> size of its blocks
  c2 amber  -> downsample -> length of the steps in the wave
  c3 bone   -> wet        -> length of the arrow

device: utility
job: level and place two channels
metaphor: a seesaw with twins
  c1 cobalt -> gain      -> height of the post
  c2 amber  -> pan       -> tilt of the plank
  c3 bone   -> width     -> distance between the twins
  c4 ember  -> bass mono -> size of the foot
  switches: mono puts the twins side by side, swap exchanges them, phase hangs one
  upside down, dc filter closes the ground line

device: chorus
job: turn one voice into several
metaphor: a choir
  c1 cobalt -> rate or sync, feedback -> wave speed, wave height and sign
  c2 amber  -> depth, voices          -> height differences, number of singers
  c3 bone   -> delay, ensemble        -> height of the steps, bow ties
  c4 ember  -> spread, mix            -> distance and size of the lamps

signal layer: none: omitted, not faked
idle: none, like EQ3, COMP and LIMITER
bypass look: the same picture in grey
```

Rubric, scored by the author: colour wiring 2, live readout 2, one-frame response 2, four controls 1 (the chorus keeps its nine), metaphor 2, navigation 2, idle life 0, no fuzz 2, palette 2, type and copy 1 (the switches keep their capitals), performance 1 (nothing repaints at rest; paint time was not measured), delight 2. Total 19 of 24. The usual pass is 20. The missing points are the idle movement, which the three pictures the owner likes don't have either, and the chorus's nine knobs, which were kept.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Rust tests | `python3 scripts/test-local.py` | 3,346 passed, 0 failed |
| Audio thread | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | Passed |
| Scripts, layout, licences | the three commands in `AGENTS.md` | Passed |
| Undo | `undo_waits_for_every_kind_of_take` | Failed without the fix, passes with it |
| Pictures | `studio_effect_stages_tests.rs` | Every setting changes its picture, extremes stay on the stage, nothing repaints at rest |
| Boxes | `every_device_shows_its_whole_face_in_its_box`, now with the app's own theme | It found the cut rows of UTILITY and SAMPLER, and passes after the fixes |
| Dead output | `a_dead_output_after_stop_ends_the_performance` | Passed with a private test output that is made to look dead |
| Audio output | none | Not tested. No audio code changed. |

The follow-up picture tests count cycles for all seven divisions and check swapping either inverted channel with mono on or width at zero. The local results above describe the combined revision.

## 4. Known issues and limitations

- Undo was tested with a performance in place in a test, not by playing a live set in the app.
- The menu items for undo stay available during a take. They say why undo has to wait.

## 5. What remains: next priorities

P2: the owner decides whether the pictures look right.

## 6. Git state and deliverables

- One pull request from `claude/faces-undo`. The pull request has the reviewed commit, the review and the CI results.
- Secret and privacy checks: no personal projects, captures or credentials are in the change.

## 7. Next-agent handoff

Add a picture for another effect in `studio_effect_stages.rs`, give it an arm in `paint_fx_stage`, and list its settings in `studio_effect_stages_tests.rs`. A part has the colour of the knob that moves it.
