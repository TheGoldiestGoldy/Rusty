# Brief 440 · Capture overlap policy and replay hardening · 12 December 2026

**Status** · Review follow-ups for PR #132 are implemented on `codex/440-session-recording`. Nothing is merged or installed.

## What I implemented

- Capturing over a span that already holds Arrangement clips is refused instead of layering. `crates/daw-ui/src/studio_session_performance.rs` checks at start (`performance_start_blocked`, for tracks that have Session slot clips) and again at publish, before any mutation, per placed clip. Both messages are lowercase and say to clear the clips or choose another range, naming the track and bar. The publish refusal is atomic: project and `next_id` are unchanged. A second, identical take is refused too. A refused publish loses that performance, because the traced tracks are only known after playback, so the start check is the user's main protection.
- Recorded Session clips refuse trim, split, copy/paste, duplicate, consolidate, insert silence and delete time when the edit reaches them, with a message saying to delete the clip and record again. Mixer events sit at absolute ticks and are not tied to a clip, so moving them with an edit is not cheap. Moving a clip whole is not blocked (its mixer moves stay where they were). The limit is written in `docs/PROJECT_FORMAT.md`.
- Loading a project that holds an invalid captured clip now names the clip and track (`Project::captured_clip_problem`).
- `drain` says "removed or replaced during capture" for a clip whose slot changed mid-take.
- Restored the stopped, Session-visible, frozen-target Record test as `brief201_stopped_session_record_never_arms_or_records_into_a_frozen_arrangement_target`. Stopped Record in Session now starts a performance capture, not an Arrangement audio take, so it asserts nothing is armed, recorded or changed. Frozen tracks are still rejected at publish.
- New `rt_no_alloc` test `arrangement_replay_lanes_prepare_launch_stop_and_seek_without_allocating`: audio and MIDI replay lanes with Initial (with opening audio state), Launch and Stop cues, then two seeks, all under `assert_no_alloc`.
- Merged origin/main (including #138). `migrate.rs` has one function per version and schema 15.
- `docs/PROJECT_FORMAT.md` now lists every capture field, the ±1 s offset and 131,072-event limits, orphan mix pruning and the overlap policy.

## Verification

See the gate table posted on the PR. A mutation check put `Vec::with_capacity(64)` at the top of `prepare_replay`: the new test aborted with "memory allocation of 64 bytes failed". The file was restored afterwards.

## Known issues

- Local debug test `automation_gesture_tests::recorded_gesture_plays_and_exports_identically` overflows its stack on main; run with `RUST_MIN_STACK=16777216`. CI passes.
- Not verified: desktop mouse use, speaker output and the 32-bar owner capture.
- Moved captured clips replay against their original mixer moves.
