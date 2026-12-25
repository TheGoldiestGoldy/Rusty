# Rustie Agent Report: 2026-12-25 / save a plug-in knob only once the plug-in has it

> **Status:** Implemented and tested with the test plug-in. Not tried in the running app.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/knob-save`, branch `claude/knob-save-confirmed`
> **Agent and date:** Claude writer, 25 December 2026

## 1. What I implemented

Two follow-ups from the review of pull request 334. Both were real.

- **A value called saved too early.** Rusty took a value as delivered when the audio thread had emptied its queue, then slept for one callback. The value can still wait behind up to 64 audio blocks, or in a block the full queue refused. A state captured then is older than the value, and the value lost its unsaved mark.
- **A knob held through Stop.** A gesture that ended after Stop or Pause stored nothing, because a stopped plug-in gets no values. The project, and so an export, kept the value from before the gesture. The same held for a mouse-wheel turn that Stop interrupted.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Delivery | `crates/daw-engine/src/live_plugin.rs`, `crates/daw-ui/src/studio_live_plugins.rs` | Each value set by hand has a serial number. A block carries the newest one, and the bridge confirms it after the plug-in has processed that block | Working in tests |
| Saved mark | `studio_plugin_hand_set.rs`, `studio_plugin_start.rs` | The fixed sleep is gone. A value counts as saved only if it was confirmed before the capture. A late one is captured in a later frame, once confirmed | Working in tests |
| Stop and Pause | `studio.rs`, `studio_plugin_hand_set.rs`, `studio_plugin_params.rs`, `studio_rack_editor.rs` | A knob still held on Rusty's card is stored before the stream parks, as one undo step. Not during a recording or Session take, and not when a Session clip has automated the plug-in | Working in tests |
| Tests | `live_plugin.rs`, `studio_plugin_start_tests.rs` | Nine new tests | Passed |

An independent review of `99046b649` found two faults in the Stop part, both fixed here test-first:

- With Session automation on the plug-in, taking its state starts a second worker, which could hold Stop for seconds with audio playing. Stop and Pause never start one now.
- Stop waited for the knob before it ended a recording, so the take could grow. It no longer waits while one runs.

A late capture also waits until a new drag of the same plug-in ends, so it cannot split that drag into two undo steps. This has no test of its own.

The audio thread copies one more number per value and per block. It allocates and locks nothing new.

## 2. Current state and real screenshots

No visual change.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Before the fix | the two new engine tests and five new interface tests on the old code | All seven failed. With the worker held back 100 ms: "the project holds Some(0.2) and calls it saved". Held through Stop or Pause: 0.2 instead of 0.9 |
| Review faults, before their fix | `stop_starts_no_second_worker_for_a_held_knob`, `stop_does_not_wait_for_a_held_knob_while_recording` | Both failed: a third worker was started; the state was fetched during the recording |
| Engine tests | `scripts/test-local.py -p daw-engine -- live_plugin` | 42 passed, 0 failed |
| Interface tests | `scripts/test-local.py -p daw-ui -- plugin history knob wheel rack export stop_ session_performance`, with `main` at `f085eb2` merged | 529 passed, 0 failed |
| Repeats | `scripts/test-local.py -p daw-ui -- plugin_start_tests` | 53 passed, 0 failed, in each of 5 runs before the review. After it: 55 passed, 0 failed, in each of 2 runs |
| Audio thread | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 92 passed, 1 ignored |
| Clippy | `clippy -p daw-engine -p daw-ui -p daw-plugin-host --all-targets --locked -- -D warnings` | Passed |
| Format, source layout | `cargo fmt --all -- --check`, `scripts/check-source-layout.py` | Passed |
| Full suite, running app, commercial plug-ins, sound | none | Not tested |

## 4. Known issues and limitations

- Turning a knob further after Stop still reaches the project only at the next Play. An export before that uses the value the knob had at Stop.
- Letting go of a knob, Save, Export and Stop still wait on the interface thread for the plug-in, as knob release and Save did before. The wait for a value has the old limit, 40 ms or two callbacks, without the extra sleep. Stop waits only when a knob is held and nothing records, and skips a plug-in that does not confirm in that time; its value stays unsaved. Fetching the state after that has the existing 1.2 s limit.
- After Stop during a recording, or with Session automation on the plug-in, a held knob's value stays unsaved until the next Play.
- If a worker marks a block's audio as substituted, the next good block confirms that block's values too. No worker in this repository sends that mark.
- A value moved in the plug-in's own window during playback is not stored at Stop. Storing it there would add an undo step after the user's last edit, which an existing test forbids.
- If a busy plug-in has not confirmed a knob that was let go just before Stop, the value stays unsaved until the next Play, and the project says so.
- A value stored in a later frame can become its own undo step.

## 5. What remains: next priorities

- P2: fetch plug-in states without waiting on the interface thread. Acceptance: Stop and Save return at once while a test worker is held back.
- P2: let an export include values the plug-in has not received. Acceptance: turn a knob while stopped, export, and hear the new value.

## 6. Git state and deliverables

- Branch `claude/knob-save-confirmed`; see the pull request for the head. Committed and pushed: Yes.
- Secret/privacy checks: diff read; no personal data or secrets.

## 7. Next-agent handoff

`LivePluginWorker::send` is the confirmation. Code that builds a new reply block must copy `param_serial` from the block it answers, as the shared-memory bridge does. A forgotten copy leaves values unsaved; it does not lose them.
